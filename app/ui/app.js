const {invoke,Channel}=window.__TAURI__.core;
const $=id=>document.getElementById(id);
let busy=false, stopped=false;

const message=text=>{$("msg").textContent=text;invoke("expand",{open:!!text})};

// "double 115 238" -> "Clicked"
const words={click:"Clicked",double:"Double-clicked",move:"Moved the pointer",drag:"Dragged",scroll:"Scrolled",
 type:"Typed",press:"Pressed",wait:"Waited",hold:"Held",release:"Released",inspect:"Looked closer",point:"Pointed"};
const plain=line=>{
 const [,verb,rest]=line.match(/^(\S*)\s*(.*)$/s);
 if(verb==="open")return "Opened "+rest.replaceAll('"',"");
 if(verb==="done")return rest.replace(/^"|"$/g,"")||"Done";
 return (words[verb]||line)+(verb==="press"||verb==="type"?" "+rest:"");
};

async function waitReady(){
 for(;;){
  if(stopped)throw "Stopped";
  try{return await invoke("readiness")}
  catch(err){
   err=String(err);
   if(!/Starting|Restarting|did not|exited/.test(err))throw err;
   $("step").textContent="Getting ready…";
  }
  await new Promise(done=>setTimeout(done,200));
 }
}

$("form").onsubmit=async e=>{
 e.preventDefault();
 const task=$("task").value.trim();
 if(!task)return;
 if(busy){
  // Mid-task: the words join the running task, like a message to Claude.
  try{await invoke("add",{text:task});$("task").value="";$("step").textContent="Added: "+task}
  catch(err){$("step").textContent=String(err)}
  return;
 }
 busy=true;stopped=false;
 document.body.classList.add("busy");
 $("task").value="";$("task").placeholder="Add a message…";
 message("");
 $("step").textContent="Thinking…";
 const start=performance.now();
 const tick=()=>{$("timer").textContent=((performance.now()-start)/1000).toFixed(1)+" s"};
 const timer=setInterval(tick,100);
 let said="", last="Done";
 const updates=new Channel();
 updates.onmessage=text=>{
  const i=text.indexOf("|"), kind=text.slice(0,i), body=text.slice(i+1);
  if(kind==="say"){said=body;$("step").textContent=body;return}
  if(kind==="note"){$("step").textContent=body;return}
  last=plain(body.slice(2));
  $("step").textContent=body[0]==="×"?"Trying again…":last;
 };
 try{
  await waitReady();
  await invoke("run",{task,updates});
  $("task").value="";
  message(said||last);
 }catch(err){message(String(err))}
 finally{
  clearInterval(timer);tick();
  busy=false;document.body.classList.remove("busy");
  $("task").placeholder="Control computer";
  $("task").focus();
 }
};
$("stop").onclick=()=>{stopped=true;$("step").textContent="Stopping…";invoke("stop")};
$("hide").onclick=()=>invoke("hide");
$("grip").onmousedown=()=>invoke("drag");
$("task").oninput=()=>{if($("msg").textContent)message("")};
window.onkeydown=e=>{if(e.key==="Escape" && !busy)invoke("hide")};
window.onfocus=()=>$("task").focus();
