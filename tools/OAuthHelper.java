package com.servepeak.hunterstory;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.Intent;
import android.os.Bundle;

import com.google.android.gms.auth.api.identity.AuthorizationClient;
import com.google.android.gms.auth.api.identity.AuthorizationRequest;
import com.google.android.gms.auth.api.identity.AuthorizationResult;
import com.google.android.gms.auth.api.identity.Identity;
import com.google.android.gms.common.api.ApiException;
import com.google.android.gms.common.api.Scope;
import com.google.android.gms.tasks.Task;
import com.google.android.gms.tasks.Tasks;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeUnit;

/**
 * Native Google sign-in helper (compiled into classes.dex with the
 * Play-services auth AARs by tools/build_apk.sh).
 *
 * Google no longer accepts custom-scheme or loopback redirects for
 * Android OAuth clients, so the game cannot use a browser redirect.
 * This activity runs Play services' AuthorizationClient instead: it
 * requests offline access for the Drive app-data scope, launches the
 * system consent UI when needed, and writes the resulting server auth
 * code (and access token if present) to oauth_result.txt in the app
 * files dir, where the Rust cloud worker polls it and exchanges the
 * code itself. No client secret is involved (public client, same
 * trust model as the desktop installed-app client).
 *
 * Launched by Rust via an explicit intent carrying extras:
 *   server_client_id (String, web client id), scope (String).
 * Result file format (line based): code=..., access_token=...,
 * error=..., status=... (ApiException status code when available).
 *
 * The authorize() task is awaited on a background thread; when a
 * resolution is needed the PendingIntent is sent with
 * startIntentSenderForResult and the outcome handled in
 * onActivityResult, then the result file is written and the game
 * (NativeActivity) is brought back to the foreground.
 */
public class OAuthHelper extends Activity {
    private static final int REQ_AUTHORIZE = 8801;
    private static final long TASK_TIMEOUT_SEC = 120;

    private AuthorizationClient authClient;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        final String serverClientId = getIntent().getStringExtra("server_client_id");
        final String scopeUri = getIntent().getStringExtra("scope");
        // Only request offline access (server auth code / refresh
        // token) when the app can actually exchange the code - it
        // needs the web client secret. Otherwise ask for a plain
        // access token, which the app uses directly.
        final boolean wantOffline = getIntent().getBooleanExtra("offline", false);
        if (serverClientId == null || serverClientId.isEmpty()
                || scopeUri == null || scopeUri.isEmpty()) {
            writeResult("error=missing server_client_id/scope extras\n");
            finishAndReturn();
            return;
        }
        Thread worker = new Thread(new Runnable() {
            @Override
            public void run() {
                try {
                    authClient = Identity.getAuthorizationClient(OAuthHelper.this);
                    List<Scope> scopes = new ArrayList<>();
                    scopes.add(new Scope(scopeUri));
                    AuthorizationRequest.Builder builder = new AuthorizationRequest.Builder()
                            .setRequestedScopes(scopes);
                    // Offline access (refresh token / server auth code)
                    // requires the web client secret at exchange time
                    // (Google: "client_secret is missing."). When no
                    // secret was supplied, skip it: GMS then returns a
                    // plain access token, which the app uses directly.
                    if (wantOffline) {
                        builder.requestOfflineAccess(serverClientId);
                    }
                    AuthorizationRequest request = builder.build();
                    Task<AuthorizationResult> task = authClient.authorize(request);
                    AuthorizationResult result =
                            Tasks.await(task, TASK_TIMEOUT_SEC, TimeUnit.SECONDS);
                    if (result.hasResolution()) {
                        final PendingIntent pending = result.getPendingIntent();
                        runOnUiThread(new Runnable() {
                            @Override
                            public void run() {
                                if (OAuthHelper.this.isFinishing()) {
                                    return;
                                }
                                try {
                                    // startIntentSenderForResult (NOT
                                    // PendingIntent.send): send() launches
                                    // as a background/new-task start and
                                    // Android BAL-blocks the consent
                                    // activity (result code 102); this
                                    // attributes the launch to us.
                                    OAuthHelper.this.startIntentSenderForResult(
                                            pending.getIntentSender(), REQ_AUTHORIZE,
                                            new Intent(), 0, 0, 0);
                                } catch (android.content.IntentSender.SendIntentException e) {
                                    writeResult("error=resolution intent cancelled\n");
                                    finishAndReturn();
                                }
                            }
                        });
                        // Stay alive until onActivityResult writes the
                        // result file and finishes this activity. The
                        // Rust worker also times out on its own if the
                        // user abandons the consent screen.
                        while (!OAuthHelper.this.isFinishing()) {
                            try {
                                Thread.sleep(100);
                            } catch (InterruptedException ignored) {
                            }
                        }
                    } else {
                        writeFromResult(result);
                        finishAndReturn();
                    }
                } catch (Throwable t) {
                    writeError(unwrap(t));
                    finishAndReturn();
                }
            }
        }, "hs-oauth");
        worker.start();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQ_AUTHORIZE) {
            return;
        }
        try {
            // CRITICAL: do NOT gate on resultCode == RESULT_OK. The
            // Identity consent activity (AuthorizationActivity)
            // returns RESULT_CANCELED (0) even on success in current
            // Play services builds; the AuthorizationResult rides in
            // the Intent extras. Gating on resultCode made every
            // successful account pick report "user cancelled".
            // Parse the Intent first; only if that yields nothing do
            // we look at resultCode (cancel vs error).
            // Diagnostic: dump the raw status extra FIRST. When GMS
            // fails after the account pick it returns an error Status
            // in the Intent (e.g. 8:[28405]); its message/setup names
            // the real cause. Without this we only see the code.
            try {
                android.os.Parcelable p = data == null ? null
                        : data.getParcelableExtra("status");
                if (p instanceof com.google.android.gms.common.api.Status) {
                    com.google.android.gms.common.api.Status st =
                            (com.google.android.gms.common.api.Status) p;
                    android.util.Log.w("OAuthHelper", "consent status="
                            + st.getStatusCode() + " msg=" + st.getStatusMessage());
                }
            } catch (Throwable ignored) {
            }
            AuthorizationResult result = null;
            Throwable parseErr = null;
            try {
                result = authClient.getAuthorizationResultFromIntent(data);
            } catch (Throwable t) {
                parseErr = t;
            }
            if (result != null && !result.hasResolution()) {
                writeFromResult(result);
            } else if (result != null && result.hasResolution()) {
                // A second resolution round (rare: consent granted but
                // a further step needs UI). Re-launch it; the next
                // onActivityResult carries the final result.
                final PendingIntent pending2 = result.getPendingIntent();
                try {
                    startIntentSenderForResult(
                            pending2.getIntentSender(), REQ_AUTHORIZE,
                            new Intent(), 0, 0, 0);
                    return;
                } catch (android.content.IntentSender.SendIntentException e) {
                    writeResult("error=second resolution launch failed: " + e + "\n");
                }
            } else if (resultCode == RESULT_OK) {
                writeResult("error=consent returned OK but no parseable result"
                        + " (data=" + data + ")\n");
            } else if (parseErr != null) {
                writeError(unwrap(parseErr));
            } else {
                // No result in the Intent and not OK: genuine cancel
                // (user backed out of the picker/consent), or GMS
                // returned an empty Intent. Distinguish by data==null.
                // Rust maps this to one plain "User cancelled
                // connection" message; the resultCode stays for logs.
                android.util.Log.i("OAuthHelper", "cancel resultCode=" + resultCode
                        + " data=" + (data != null));
                writeResult("error=user cancelled Google sign-in\n");
            }
        } catch (Throwable t) {
            writeError(unwrap(t));
        } finally {
            // Only finish when we wrote a result (the re-launch branch
            // returns above without finishing).
            if (!isFinishing()) {
                finishAndReturn();
            }
        }
    }

    private void writeFromResult(AuthorizationResult result) {
        String code = null;
        String access = null;
        try {
            code = result.getServerAuthCode();
        } catch (Throwable ignored) {
        }
        try {
            access = result.getAccessToken();
        } catch (Throwable ignored) {
        }
        if ((code == null || code.isEmpty()) && (access == null || access.isEmpty())) {
            writeResult("error=authorization returned no code or token; scopes="
                    + result.getGrantedScopes() + "\n");
            return;
        }
        StringBuilder sb = new StringBuilder();
        if (code != null && !code.isEmpty()) {
            sb.append("code=").append(code).append('\n');
        }
        if (access != null && !access.isEmpty()) {
            sb.append("access_token=").append(access).append('\n');
        }
        writeResult(sb.toString());
    }

    private void writeError(Throwable t) {
        String msg = t == null ? "unknown error" : String.valueOf(t);
        StringBuilder sb = new StringBuilder("error=").append(msg.replace('\n', ' '));
        if (t instanceof ApiException) {
            ApiException ae = (ApiException) t;
            sb.append(" status=").append(ae.getStatusCode());
            String sm = ae.getStatusMessage();
            if (sm != null) {
                sb.append(" status_message=").append(sm.replace('\n', ' '));
            }
        }
        writeResult(sb.append('\n').toString());
    }

    private static Throwable unwrap(Throwable t) {
        return t;
    }

    private void writeResult(String body) {
        try {
            File out = new File(getFilesDir(), "oauth_result.txt");
            try (FileOutputStream fos = new FileOutputStream(out)) {
                fos.write(body.getBytes(StandardCharsets.UTF_8));
            }
        } catch (Exception ignored) {
            // Rust worker times out with a clear error either way.
        }
    }

    private void finishAndReturn() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    Intent back = new Intent(OAuthHelper.this, android.app.NativeActivity.class);
                    back.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
                    startActivity(back);
                } catch (Throwable ignored) {
                }
                finish();
            }
        });
    }
}
