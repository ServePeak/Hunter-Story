import zlib, struct, collections, re, json, os, sys
data=open('hunterstory.swf','rb').read()
assert data[:3]==b'CWS'
body=zlib.decompress(data[8:])
open('analysis/decompressed.bin','wb').write(body)
# header
nbits=body[0]>>3
off=(5+4*nbits+7)//8
framerate=struct.unpack('<H',body[off:off+2])[0]/256
framecount=struct.unpack('<H',body[off+2:off+4])[0]
print(f"rectbits={nbits} framerate={framerate} frames={framecount} decompressed={len(body)}")

def parse_tags(buf, start=0):
    tags=[]; p=start
    while p < len(buf):
        if p+2>len(buf): break
        h=struct.unpack('<H',buf[p:p+2])[0]; code=h>>6; ln=h&0x3f; p+=2
        if ln==0x3f:
            if p+4>len(buf): break
            ln=struct.unpack('<I',buf[p:p+4])[0]; p+=4
        tags.append((code,buf[p:p+ln],p))
        p+=ln
        if code==0: break
    return tags

tags=parse_tags(body, off+4)
print("top tags", len(tags), collections.Counter(c for c,_,_ in tags))

# Canonical AVM1 opcodes (SWF6+ / Flash MX era). Numeric is ground truth.
# 0x04 NextFrame, 0x05 PrevFrame, 0x06 Play, 0x07 Stop, 0x0A Add,0x0B Sub,0x0C Mul,0x0D Div,
# 0x0E Equal,0x0F Less,0x10 And,0x11 Or,0x12 Not,0x13 StringEqual,0x14 StringLength,0x15 StringSubstr...
# High opcodes (>=0x80 have u16 length):
OPS={
0x04:'NextFrame',0x05:'PrevFrame',0x06:'Play',0x07:'Stop',0x08:'ToggleQuality',0x09:'StopSounds',
0x0A:'Add',0x0B:'Subtract',0x0C:'Multiply',0x0D:'Divide',0x0E:'Equals',0x0F:'LessThan',0x10:'And',0x11:'Or',0x12:'Not',
0x13:'StringEquals',0x14:'StringLength',0x15:'Substring',0x17:'Pop',0x18:'ToInteger',0x19:'ToNumber',0x1A:'ToString',
0x1B:'AddString?',0x1C:'GetVariable',0x1D:'SetVariable',0x1E:'CharCodeAt?',0x20:'MBCharCodeAt?',0x26:'?',0x28:'Return',
0x2A:'Modulo',0x2E:'LoadMovie?',0x3C:'SetVariable?',0x3D:'If(old)',0x3E:'Call?',0x3F:'CallFunction(old)',
0x40:'CallMethod?',0x44:'NewObject?',0x4B:'TargetPath?',0x4C:'With(old)',0x4D:'GotoFrame(old)',0x4E:'GetMember',
0x4F:'SetMember',0x50:'Increment',0x51:'Decrement',0x52:'DefineLocal',0x53:'CallFunction',0x54:'Return',
0x55:'Modulo',0x56:'WaitForFrame',0x57:'SetTarget',0x58:'GoToLabel',0x59:'WaitForFrame2',
0x66:'GotoFrame',0x67:'GetURL',0x68:'GotoLabel?',0x69:'WaitForFrame?',0x76:'Pop?',0x77:'?',0x7A:'?',
0x81:'Jump',0x83:'FSCommand',0x87:'GotoFrame2?',0x88:'ConstantPool',0x89:'WaitForFrame?',0x8B:'DefineLocal2?',
0x8C:'Delete?',0x8D:'DefineLocal?',0x8E:'CallFunction?',0x8F:'Return?',0x94:'DefineFunction2',0x96:'Push',
0x97:'BranchAlways?',0x99:'Jump',0x9A:'GetURL2?',0x9B:'DefineFunction',0x9C:'If',0x9D:'CallFunction',
0x9E:'CallMethod',0x9F:'GetVariableOld?',0xA0:'GetMember',0xA1:'SetMember',0xA2:'Increment',0xA3:'Decrement',
0x8A:'?',0x92:'?',0x93:'?',0x95:'?',0x9B:'DefineFunction',
}
# What actually matters: 0x88 ConstantPool, 0x96 Push, 0x9B DefineFunction, 0x94 DefineFunction2, 0x9D If, 0x99 Jump, 0x8D GotoFrame, 0x87 GotoFrame2/Label?
# We saw empirically: 0x1C = GetVariable (followed by Push const varname? Actually pattern Push const; GetVariable)
# 0x1D? not seen often. 0x4E/0x4F = GetMember/SetMember (Push obj; Push name; GetMember)
# 0x52 = DefineLocal (Push value; Push varname; DefineLocal?) Wait sequence Push reg? Let's keep numeric dump.

def parse_actions(buf):
    out=[]; i=0
    while i < len(buf):
        start=i
        c=buf[i]; i+=1
        if c==0:
            out.append((c,b'',start)); break
        ln=0
        if c>=0x80:
            if i+2>len(buf): break
            ln=struct.unpack('<H',buf[i:i+2])[0]; i+=2
        if i+ln>len(buf):
            out.append((c,buf[i:],start)); break
        out.append((c,buf[i:i+ln],start)); i+=ln
    return out

def fmt_push(pl,pool):
    j=0; vals=[]
    while j < len(pl):
        t=pl[j]; j+=1
        if t==0:
            e=pl.find(b'\x00',j)
            if e<0: vals.append('str?'); break
            vals.append('"'+pl[j:e].decode('utf8','replace')+'"'); j=e+1
        elif t==1:
            if j+4>len(pl): vals.append('float?SHORT'); break
            vals.append(repr(struct.unpack('<f',pl[j:j+4])[0])); j+=4
        elif t==2: vals.append('null')
        elif t==3: vals.append('undefined')
        elif t==4:
            if j>=len(pl): vals.append('reg?SHORT'); break
            vals.append(f'reg{pl[j]}'); j+=1
        elif t==5:
            if j>=len(pl): vals.append('bool?SHORT'); break
            vals.append('true' if pl[j] else 'false'); j+=1
        elif t==6:
            if j+8>len(pl): vals.append('double?SHORT'); break
            vals.append(repr(struct.unpack('<d',pl[j:j+8])[0])); j+=8
        elif t==7:
            if j+4>len(pl): vals.append('int32?SHORT'); break
            vals.append(str(struct.unpack('<i',pl[j:j+4])[0])); j+=4
        elif t==8:
            if j>=len(pl): vals.append('const8?SHORT'); break
            idx=pl[j]; j+=1; vals.append(f'const[{idx}]="{pool[idx]}"' if idx < len(pool) else f'const8[{idx}]')
        elif t==9:
            if j+2>len(pl): vals.append('const16?SHORT'); break
            idx=struct.unpack('<H',pl[j:j+2])[0]; j+=2; vals.append(f'const[{idx}]="{pool[idx]}"' if idx < len(pool) else f'const16[{idx}]')
        else:
            vals.append(f'?pushType{t}@{j-1}'); break
    return ' '.join(vals)

def disasm(buf, header):
    acts=parse_actions(buf)
    pool=[]
    # first pass pool (pool is set at start in practice; but may be redefined)
    for c,pp,_ in acts:
        if c==0x88:
            pool=[]
            if len(pp)>=2:
                cnt=struct.unpack('<H',pp[:2])[0]; j=2
                for _ in range(cnt):
                    e=pp.find(b'\x00',j)
                    if e<0: break
                    pool.append(pp[j:e].decode('utf8','replace')); j=e+1
            break
    lines=[header, f'pool({len(pool)}): {pool}']
    curpool=list(pool)
    for ai,(c,pp,off) in enumerate(acts):
        name=OPS.get(c, f'op_{c:02X}')
        if c==0x88:
            curpool=[]
            if len(pp)>=2:
                cnt=struct.unpack('<H',pp[:2])[0]; j=2
                for _ in range(cnt):
                    e=pp.find(b'\x00',j)
                    if e<0: break
                    curpool.append(pp[j:e].decode('utf8','replace')); j=e+1
            lines.append(f'{ai:5d} @{off:5d} ConstantPool n={cnt} {curpool}')
        elif c==0x96:
            lines.append(f'{ai:5d} @{off:5d} Push {fmt_push(pp,curpool)}')
        elif c==0x9B:
            e=pp.find(b'\x00')
            nm=pp[:e].decode('utf8','replace') if e>=0 else '?'
            rest=pp[e+1:] if e>=0 else pp
            if len(rest)>=4:
                npar=struct.unpack('<H',rest[:2])[0]; blen=struct.unpack('<H',rest[2:4])[0]
                params=[]
                j=4
                for _ in range(npar):
                    ee=rest.find(b'\x00',j)
                    if ee<0: break
                    params.append(rest[j:ee].decode('utf8','replace')); j=ee+1
                lines.append(f'{ai:5d} @{off:5d} DefineFunction "{nm}" params={params} bodyLen={blen} bodyAt={j}')
            else:
                lines.append(f'{ai:5d} @{off:5d} DefineFunction "{nm}" raw={pp.hex()}')
        elif c==0x94:
            e=pp.find(b'\x00')
            nm=pp[:e].decode('utf8','replace') if e>=0 else '?'
            lines.append(f'{ai:5d} @{off:5d} DefineFunction2 "{nm}" len={len(pp)} head={pp[:40].hex()} strings={re.findall(rb"[ -~]{2,}",pp)[:8]}')
        elif c in (0x99,0x9D,0x9C,0x81):
            o=struct.unpack('<h',pp[:2])[0] if len(pp)>=2 else 0
            lines.append(f'{ai:5d} @{off:5d} {name} ({hex(c)}) offset={o} raw={pp.hex()}')
        elif len(pp)<=16:
            # include printable
            ss=re.findall(rb'[ -~]{3,}',pp)
            lines.append(f'{ai:5d} @{off:5d} {name} ({hex(c)}) {pp.hex()} {ss if ss else ""}')
        else:
            ss=re.findall(rb'[ -~]{3,}',pp)
            lines.append(f'{ai:5d} @{off:5d} {name} ({hex(c)}) len={len(pp)} strings={ss[:8]} head={pp[:32].hex()}')
    return '\n'.join(lines), pool, acts

os.makedirs('analysis/scripts', exist_ok=True)
os.makedirs('analysis/assets/texts', exist_ok=True)
all_pools={}
counts=collections.Counter()
sprite_info=[]
button_info=[]

def scan_tags(taglist, prefix):
    for ti,(code,pl,off) in enumerate(taglist):
        counts[code]+=1
        if code==12:
            txt,pool,acts=disasm(pl, f'# {prefix} DoAction tagIdx={ti} fileoff={off} bytes={len(pl)}')
            fn=f'analysis/scripts/{prefix}_tag{ti}_DoAction.txt'.replace('/','_')
            open(fn,'w').write(txt)
            all_pools[f'{prefix}:{ti}']={'pool':pool,'bytes':len(pl),'acts':[(hex(c),o) for c,_,o in acts]}
            print(f'DoAction {prefix}:{ti} {len(pl)}B pool={len(pool)} acts={len(acts)} -> {fn}')
        elif code==59: # DoInitAction (sprite-scoped, actually tag 59)
            txt,pool,acts=disasm(pl, f'# {prefix} DoInitAction tagIdx={ti} bytes={len(pl)}')
            fn=f'analysis/scripts/{prefix}_tag{ti}_DoInitAction.txt'.replace('/','_')
            open(fn,'w').write(txt)
            all_pools[f'{prefix}:{ti}:init']={'pool':pool,'bytes':len(pl)}
            print(f'DoInitAction {prefix}:{ti} -> {fn}')
        elif code==37: # DefineSprite: id u16, frames u16, then sub-tags
            sid=struct.unpack('<H',pl[:2])[0]; frames=struct.unpack('<H',pl[2:4])[0]
            sprite_info.append((prefix,sid,frames,ti,len(pl)))
            sub=parse_tags(pl,4)
            scan_tags(sub, f'{prefix}/sprite{sid}')
        elif code==34: # DefineButton2: id, flags, actions...
            sid=struct.unpack('<H',pl[:2])[0]
            button_info.append((prefix,sid,ti,len(pl)))
            # Button records then action blocks: parse conservatively - find action blocks by scanning?
            # Structure: u16 id, u8 reserved, u16 actionOffset (0 if none)
            # Buttons records until 0x00, then ActionRecord stream until 0x00, then another if offset!=0
            # We'll extract trailing action bytes: try parse button records
            try:
                ao=struct.unpack('<H',pl[2:4])[0] if len(pl)>=4 else 0
                # ao is offset from start? spec: offset from after header? We'll scan for action blocks heuristically later; save raw
                open(f'analysis/scripts/{prefix}_btn{sid}_tag{ti}.bin','wb').write(pl)
                if ao and ao < len(pl):
                    abuf=pl[ao:]
                    txt,pool,acts=disasm(abuf, f'# {prefix} Button{sid} actions(atOffset {ao}) tagIdx={ti}')
                    fn=f'analysis/scripts/{prefix}_btn{sid}_tag{ti}_actions.txt'.replace('/','_')
                    open(fn,'w').write(txt)
                    print(f'Button {prefix}:{sid} tag{ti} actionOffset={ao} len={len(pl)} acts={len(acts)} -> {fn}')
            except Exception as e:
                print('button parse err',prefix,sid,e)
        elif code==7: # DefineButton (v1) similar but no offset?
            pass

scan_tags(tags,'main')
print('sprites',len(sprite_info))
for s in sprite_info: print(' sprite',s)
print('buttons',len(button_info))
json.dump(all_pools, open('analysis/pools.json','w'), indent=1)
json.dump({'sprites':sprite_info,'buttons':button_info,'tag_counts':{str(k):v for k,v in counts.items()}}, open('analysis/inventory.json','w'), indent=1)
print('tag counts (recursive)', dict(sorted(counts.items())))
