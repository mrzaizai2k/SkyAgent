const {invoke,Channel}=window.__TAURI__.core;
const $=id=>document.getElementById(id);
let drive=false;
let busy=false;
let ready=false;
async function refreshReadiness(){
 try{
  await invoke("readiness");
  if(!busy && !ready)$("status").textContent="Ready";
  ready=true;
 }catch(err){
  ready=false;
  if(!busy)$("status").textContent=String(err);
 }
 if(!busy)$("go").disabled=!ready;
}
refreshReadiness();
setInterval(refreshReadiness,500);
for(const mode of ["dry","drive"]) $(mode).onclick=()=>{
 drive=mode==="drive";
 $("drive").ariaPressed=String(drive);
 $("dry").ariaPressed=String(!drive);
 $("go").textContent=drive?"Review ↗":"Run ↗";
};
$("stop").onclick=$("pill-stop").onclick=()=>invoke("stop");
$("form").onsubmit=async e=>{
 e.preventDefault();
 if(busy || !ready)return;
 busy=true;
 const lock=value=>{
 for(const id of ["task","drive","dry","go"]) $(id).disabled=value;
 $("stop").disabled=!value;
 };
 lock(true);
 $("steps").replaceChildren();
 const status=$("status");
 status.textContent=drive?"Waiting for approval":"Dry-run · Connecting";
 let start=performance.now();
 const tick=()=>{$("timer").textContent=((performance.now()-start)/1000).toFixed(1)+" s"};
 const timer=setInterval(tick,100);
 const updates=new Channel();
 updates.onmessage=msg=>{
 if(msg==="Driving"){start=performance.now();status.textContent="● Driving";return}
 const i=msg.indexOf("|"),row=document.createElement("li"),time=document.createElement("time");
 time.textContent=msg.slice(0,i)+" s";
 row.append(msg.slice(i+1),time);
 $("steps").append(row);
 row.scrollIntoView({block:"nearest"});
 if(!drive)status.textContent="Dry-run · Simulating";
 };
 try{
 await invoke("run",{task:$("task").value,drive,updates});
 status.textContent=drive?"Done":"Dry-run finished";
 }catch(err){status.textContent=String(err)}
 finally{clearInterval(timer);tick();busy=false;lock(false);$("go").disabled=!ready;$("dry").click()}
};
