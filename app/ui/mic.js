// The microphone button. On until it is clicked again: silence, tasks and a
// hidden bar do not turn it off.
(()=>{
const {invoke}=window.__TAURI__.core, b=document.getElementById("mic");
const looks={off:"Turn the microphone on",wait:"Microphone: connecting…",on:"Listening",hearing:"Hearing you"};
let on=false, turn=0, ws=null, ctx=null, sound=null, tries=0, usage="";
const look=s=>{
 b.className=s;b.setAttribute("aria-pressed",on);
 b.title=looks[s]+(on?". Click to turn it off. Your voice goes to Google."+usage:"");b.setAttribute("aria-label",b.title);
};
const release=()=>{
 if(ws){ws.onclose=ws.onmessage=null;ws.close();ws=null}
 sound?.getTracks().forEach(t=>{t.onended=null;t.stop()});sound=null;
 ctx?.close().catch(()=>{});ctx=null;
};
const off=why=>{on=false;turn++;release();look("off");invoke("mic_state",{on:false});window.heard({type:"off"});if(why)window.heard({type:"problem",text:why})};
const again=mine=>{
 if(mine!==turn||!on)return;
 release();look("wait");
 if(++tries>8)return off("The microphone stopped working. Click it to try again. See speech.log if it happens again.");
 setTimeout(()=>{if(mine===turn&&on)start()},Math.min(8000,500*2**tries));
};
async function start(){
 const mine=++turn;look("wait");
 try{
  const {token,names}=await invoke("mic_on");
  if(mine!==turn)return;
  const s=await navigator.mediaDevices.getUserMedia({audio:{channelCount:1,echoCancellation:true,noiseSuppression:true,autoGainControl:true}});
  if(mine!==turn){s.getTracks().forEach(t=>t.stop());return}
  sound=s;s.getTracks()[0].onended=()=>again(mine);
  ctx=new AudioContext({sampleRate:16000});await ctx.audioWorklet.addModule("mic-worklet.js");
  if(mine!==turn)return;
  const node=new AudioWorkletNode(ctx,"mic");ctx.createMediaStreamSource(s).connect(node);node.connect(ctx.destination);
  const up=ws=new WebSocket("ws://127.0.0.1:8767");
  up.onopen=()=>up.send(JSON.stringify({token,names}));
  up.onclose=()=>again(mine);
  node.port.onmessage=e=>{if(up.readyState===1&&up.bufferedAmount<960000)up.send(e.data)};
  up.onmessage=e=>{
   const m=JSON.parse(e.data);
   if(m.type==="state"){look(m.state==="ready"?"on":"wait");if(m.state==="ready")tries=0}
   else if(m.type==="voice")look(m.on?"hearing":"on");
   else if(m.type==="usage"){usage=` Today: ${m.minutes} of ${m.limit} min, about $${m.usd.toFixed(2)}.`;look(b.className)}
   else if(m.type==="stop")return off(m.why);
   window.heard(m);
  };
 }catch(e){
  if(mine!==turn)return;
  if(e?.name==="NotAllowedError")return off("Windows does not let SkyAgent use the microphone: Settings, Privacy & security, Microphone, desktop apps.");
  if(e?.name==="NotFoundError")return off("No microphone found.");
  if(typeof e==="string"&&!/Starting|Restarting/.test(e))return off(e);
  again(mine);
 }
}
b.onclick=()=>{if(on)return off();on=true;tries=0;invoke("mic_state",{on:true});start()};
look("off");
})();
