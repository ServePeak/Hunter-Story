package com.servepeak.hunterstory;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;

/**
 * OAuth deep-link trampoline (compiled to classes.dex by tools/build_apk.sh).
 *
 * NativeActivity cannot receive the hunterstory://oauth2callback redirect,
 * so this transparent activity catches it, writes the full URI to
 * oauth_callback.txt in the app files dir (the Rust cloud worker polls
 * that file), then brings the game back to the foreground.
 */
public class OAuthTrampoline extends Activity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        try {
            Intent intent = getIntent();
            Uri data = intent == null ? null : intent.getData();
            if (data != null) {
                File out = new File(getFilesDir(), "oauth_callback.txt");
                try (FileOutputStream fos = new FileOutputStream(out)) {
                    fos.write(data.toString().getBytes(StandardCharsets.UTF_8));
                }
            }
        } catch (Exception ignored) {
            // Best effort: the Rust worker times out with a clear error.
        }
        Intent back = new Intent(this, android.app.NativeActivity.class);
        back.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        startActivity(back);
        finish();
    }
}
