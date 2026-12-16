// Offline Mock WebHID capture of ATK HUB v3.2.36 Velota(FUZZY63 V2, PID 0x12A6) RGB encoding.
// Extracted verbatim from static_useDevice-DCF5R_1-.js. NO physical device touched.
function ae(o,k,v){ o[k]=v; return o; }
function si(t,{startY:e=0,startX:a=0}={}){return t.map((n,i)=>n.map((r,s)=>({...r,y:e+i,x:a+s})))}
var li=class{static getDeviceRGBCommands(t,e,a){const n=this.resolveProtocol(t.protocol,a,t.protocolVersions),i=n==="RGB888_0x1D"&&(a??0)<200?41:void 0;return this.getRGBCommands(n,e,t.matrix,i)}static resolveProtocol(t,e,a){if(!Number.isFinite(e)||e<=0)return t;let n;for(const i of a??[])i.minVersion<=e&&(!n||i.minVersion>n.minVersion)&&(n=i);return(n==null?void 0:n.protocol)??t}static getRGBCommands(t,e,a,n,i,r){t=this.resolveProtocol(t,i,r);const s=this.configs[t];if(!s)throw new Error(`Unsupported protocol type: ${t}`);const u=[];let c=a.flat(),d=e;if(t==="RGB888_0x20"){c=[],d=[];let f=0;a.forEach((g,h)=>{var m,w;const _=((m=g[0])===null||m===void 0?void 0:m.y)??h;let C=((w=g[0])===null||w===void 0?void 0:w.x)??0;g.forEach(D=>{const S=e[f++];D.hide&&!D.keepInProtocol||(c.push(D.surround?D:{...D,y:_,x:C++}),S&&d.push(S))})})}const v=n??s.lightsPerPacket;for(let f=0;f<d.length;f+=v){const g=d.slice(f,Math.min(f+v,d.length)),h=c[f]||{y:0,x:0},m=g.map(_=>s.encodeRGB(_.rgb)).flat(),w=s.buildPacket(h.y,h.x,g.length,m);u.push(w)}return u}static getProtocolInfo(t){const e=this.configs[t];return{type:t,commandByte:`0x${e.commandByte.toString(16)}`,lightsPerPacket:e.lightsPerPacket,bytesPerLight:t==="RGB888_0x1D"?3:1}}}
ae(li,"configs",{RGB888_0x1D:{commandByte:29,lightsPerPacket:112,encodeRGB:t=>t,buildPacket:(t,e,a,n)=>[0,29,t,e,a,...n]},RGB332_0x1F:{commandByte:31,lightsPerPacket:123,encodeRGB:t=>[Wlt(t)],buildPacket:(t,e,a,n)=>[0,31,0,0,t,e,a,...n]},RGB888_0x20:{commandByte:32,lightsPerPacket:125,encodeRGB:t=>t,buildPacket:(t,e,a,n)=>[0,32,1,t,e,a,...n]}});
const PROTO = "RGB888_0x20";
const gutMatrix = si([[{h:.5,label:"esc"},{h:.5,label:"1"},{h:.5,label:"2"},{h:.5,label:"3"},{h:.5,label:"4"},{h:.5,label:"5"},{h:.5,label:"6"},{h:.5,label:"7"},{h:.5,label:"8"},{h:.5,label:"9"},{h:.5,label:"0"},{h:.5,label:"-"},{h:.5,label:"+"},{h:.5,w:2,label:"BACKSPACE"}],[{h:.5,mt:0,label:"esc"},{h:.5,mt:0,label:"1"},{h:.5,mt:0,label:"2"},{h:.5,mt:0,label:"3"},{h:.5,mt:0,label:"4"},{h:.5,mt:0,label:"5"},{h:.5,mt:0,label:"6"},{h:.5,mt:0,label:"7"},{h:.5,mt:0,label:"8"},{h:.5,mt:0,label:"9"},{h:.5,mt:0,label:"0"},{h:.5,mt:0,label:"-"},{h:.5,mt:0,label:"+"},{w:2,h:.5,mt:0,label:"BACKSPACE"}],[{w:1.5,h:.5,label:"TAB"},{h:.5,label:"Q"},{h:.5,label:"W"},{h:.5,label:"E"},{h:.5,label:"R"},{h:.5,label:"T"},{h:.5,label:"Y"},{h:.5,label:"U"},{h:.5,label:"I"},{h:.5,label:"O"},{h:.5,label:"P"},{h:.5,label:"["},{h:.5,label:"]"},{w:1.5,h:.5,label:"\\"}],[{w:1.5,h:.5,mt:0,label:"TAB"},{h:.5,mt:0,label:"Q"},{h:.5,mt:0,label:"W"},{h:.5,mt:0,label:"E"},{h:.5,mt:0,label:"R"},{h:.5,mt:0,label:"T"},{h:.5,mt:0,label:"Y"},{h:.5,mt:0,label:"U"},{h:.5,mt:0,label:"I"},{h:.5,mt:0,label:"O"},{h:.5,mt:0,label:"P"},{h:.5,mt:0,label:"["},{h:.5,mt:0,label:"]"},{w:1.5,h:.5,mt:0,label:"\\"}],[{w:1.8,h:.5,label:"CAPS LOCK"},{h:.5,label:"A"},{h:.5,label:"S"},{h:.5,label:"D"},{h:.5,label:"F"},{h:.5,label:"G"},{h:.5,label:"H"},{h:.5,label:"J"},{h:.5,label:"K"},{h:.5,label:"L"},{h:.5,label:";"},{h:.5,label:"'"},{w:2.2,h:.5,label:"ENTER"}],[{w:1.8,h:.5,mt:0,label:"CAPS LOCK"},{h:.5,mt:0,label:"A"},{h:.5,mt:0,label:"S"},{h:.5,mt:0,label:"D"},{h:.5,mt:0,label:"F"},{h:.5,mt:0,label:"G"},{h:.5,mt:0,label:"H"},{h:.5,mt:0,label:"J"},{h:.5,mt:0,label:"K"},{h:.5,mt:0,label:"L"},{h:.5,mt:0,label:";"},{h:.5,mt:0,label:"'"},{w:2.2,h:.5,mt:0,label:"ENTER"}],[{w:2,h:.5,label:"SHIFT"},{h:.5,label:"Z"},{h:.5,label:"X"},{h:.5,label:"C"},{h:.5,label:"V"},{h:.5,label:"B"},{h:.5,label:"N"},{h:.5,label:"M"},{h:.5,label:","},{h:.5,label:"."},{h:.5,label:"?"},{h:.5,label:"SHIFT"},{h:.5,label:"Up"},{h:.5,label:"Del"}],[{w:2,h:.5,mt:0,label:"SHIFT"},{h:.5,mt:0,label:"Z"},{h:.5,mt:0,label:"X"},{h:.5,mt:0,label:"C"},{h:.5,mt:0,label:"V"},{h:.5,mt:0,label:"B"},{h:.5,mt:0,label:"N"},{h:.5,mt:0,label:"M"},{h:.5,mt:0,label:","},{h:.5,mt:0,label:"."},{h:.5,mt:0,label:"?"},{h:.5,mt:0,label:"SHIFT"},{h:.5,mt:0,label:"Up"},{h:.5,mt:0,label:"Del"}],[{w:1,h:.5,label:"CTRl"},{w:1,h:.5,label:"Win"},{w:1,h:.5,label:"Alt"},{h:.5},{h:.5},{h:.5},{h:.5,label:"Space"},{h:.5},{h:.5},{h:.5},{h:.5,label:"ALT"},{h:.5,label:"FN"},{h:.5,label:"Left"},{h:.5,label:"Down"},{h:.5,label:"Right"}],[{w:1,h:.5,mt:0,label:"CTRl"},{w:1,h:.5,mt:0,label:"Win"},{w:1,h:.5,mt:0,label:"Alt"},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{w:7,h:.5,mt:0,label:"Space"},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{hide:!0,keepInProtocol:!0,h:.5,mt:0},{h:.5,mt:0,label:"ALT"},{h:.5,mt:0,label:"FN"},{h:.5,mt:0,label:"Left"},{h:.5,mt:0,label:"Down"},{h:.5,mt:0,label:"Right"}]]);

const gut = { protocol: PROTO, matrix: gutMatrix, arrangement:{row:6,col:15} };
// flat matrix position count (all keys incl. hidden), and non-hidden count
const flat = gutMatrix.flat();
const totalKeys = flat.length;
const kept = flat.filter(D => !(D.hide && !D.keepInProtocol)).length;
const plane1 = flat.filter(D => D.mt===0).length;
console.log("matrix rows:", gutMatrix.length, "totalKeys:", totalKeys, "kept(non-hide||keepInProtocol):", kept, "plane1(mt:0):", plane1);
console.log("per-row key counts:", gutMatrix.map(r=>r.length).join(","));
console.log("per-row kept counts:", gutMatrix.map(r=>r.filter(D=>!(D.hide&&!D.keepInProtocol)).length).join(","));

function capture(nColors, label){
  // colors array of {rgb:[r,g,b]}; HUB canvas supplies one per visible block.
  const colors = Array.from({length:nColors}, (_,i)=>({rgb:[255,255,255]}));
  let packets;
  try { packets = li.getDeviceRGBCommands(gut, colors, 300); }
  catch(e){ console.log(label, "ERROR", e.message); return; }
  console.log("\n=== "+label+" (input colors="+nColors+") -> packets="+packets.length+" ===");
  let totalLeds=0;
  packets.forEach((p,i)=>{
    // p = [0,32,1,row,col,count,...rgb]; reportId placeholder p[0]
    const row=p[3], col=p[4], count=p[5];
    totalLeds+=count;
    console.log("  pkt"+i+": row="+row+" col="+col+" count="+count+" bytes="+p.length+" rgbTriples="+((p.length-6)/3));
  });
  console.log("  TOTAL LEDs addressed:", totalLeds);
}
capture(126, "126-color frame (project assumption 2x63)");
capture(140, "140-color frame (full matrix positions)");
capture(63, "63-color frame (single plane)");
capture(70, "70-color frame (one plane incl fillers)");
