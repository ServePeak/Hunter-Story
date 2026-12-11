#!/usr/bin/env python3
"""Extract every SWF root frame's placements + every button's absolute zone on each timeline frame.
Output JSON to /tmp/fidelity/frames.json for comparison vs hs-render zones."""
import xml.etree.ElementTree as ET, json, os, glob
root=ET.parse('analysis/hunter.xml').getroot(); tags=list(root.find('tags'))
byid={}
for it in tags:
    for k in ('spriteId','shapeId','buttonId','characterID','fontID'):
        v=it.get(k)
        if v and v.lstrip('-').isdigit() and int(v)>=0:
            byid.setdefault(int(v),it)
def sub(it,n):
    if it is None: return None
    for c in list(it):
        if c.tag==n: return c
    return None
def mat(s):
    m=sub(s,'matrix'); ma=m.attrib if m is not None else {}
    return (int(ma.get('translateX',0))/20, int(ma.get('translateY',0))/20,
            float(ma.get('scaleX',1) or 1), float(ma.get('scaleY',1) or 1),
            ma.get('rotateSkew0'), ma.get('rotateSkew1'))
def bounds(cid):
    it=byid.get(cid)
    if it is None: return None
    for c in list(it):
        if c.tag=='shapeBounds': return {k:int(v)/20 for k,v in c.attrib.items() if k[0] in 'XY'}
    return None
def sprite_places(cid):
    it=byid.get(cid); st=sub(it,'subTags') if it is not None else None
    out=[]; f=1
    if st is None: return out
    for s in list(st):
        if s.get('type')=='ShowFrameTag': f+=1; continue
        if s.get('type')=='PlaceObject2Tag':
            out.append((f, int(s.get('characterId') or 0), s.get('name'), mat(s), s.get('depth')))
    return out
# root timeline frames
frames={}; f=1
for it in tags:
    t=it.get('type')
    if t=='ShowFrameTag': f+=1; continue
    if t=='PlaceObject2Tag':
        cid=int(it.get('characterId') or 0)
        frames.setdefault(f,[]).append({'id':cid,'name':it.get('name'),'xy':mat(it)[:2],'depth':it.get('depth'),'ratio':it.get('ratio')})
out={'root_frames':frames,'sprites':{}}
for cid in sorted(byid):
    if byid[cid].get('type')=='DefineSpriteTag':
        out['sprites'][cid]=[{'frame':ff,'id':ii,'name':nn,'xy':mm[:2],'depth':dd} for ff,ii,nn,mm,dd in sprite_places(cid)]
json.dump(out, open('/tmp/fidelity/frames.json','w'))
for fn in sorted(frames, key=int):
    print(f"ROOT frame {fn}: "+ ", ".join(f"{p['id']}{'/'+p['name'] if p['name'] else ''}@{p['xy']}" for p in frames[fn]))
