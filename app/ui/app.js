const {invoke,Channel}=window.__TAURI__.core;
const $=id=>document.getElementById(id);
let busy=false, stopped=false;

// What was said, phrase by phrase: {t: text, s: waiting|now|done|skipped|hearing}
let rows=[], step="", hearing=null;
const marks={done:"✓",now:"▸",waiting:"·",skipped:"–",hearing:"…"};
let height=0;
const fit=()=>{
 const h=52+$("list").offsetHeight+$("msg").offsetHeight+($("list").offsetHeight?6:0);
 if(h!==height){height=h;invoke("expand",{height:h})}
};
// Four rows: the one being done, the one before it, and what comes next.
const shown=()=>{
 let at=rows.findIndex(r=>r.s==="now");
 if(at<0)at=rows.findIndex(r=>r.s==="waiting");
 const from=Math.max(0,Math.min(at<0?rows.length:at-1,rows.length-4));
 const four=rows.slice(from,from+4);
 return hearing===null?four:[...four.slice(0,3),{t:hearing,s:"hearing"}];
};
const draw=()=>{
 $("list").replaceChildren(...shown().map(r=>{
  const li=document.createElement("li");li.className=r.s;
  const add=(tag,text)=>{const e=document.createElement(tag);e.textContent=text;li.append(e)};
  add("b",marks[r.s]);add("span",r.t);if(r.s==="now"&&busy)add("i",step);
  return li;
 }));
 fit();
};
const message=text=>{$("msg").textContent=text;fit()};
const doing=text=>{step=text;draw()};

// "double 115 238" -> "Clicked"
const words={click:"Clicked",double:"Double-clicked",move:"Moved the pointer",drag:"Dragged",scroll:"Scrolled",
 type:"Typed",press:"Pressed",wait:"Waited",hold:"Held",release:"Released",inspect:"Looked closer",point:"Pointed"};
const plain=line=>{
 const [,verb,rest]=line.match(/^(\S*)\s*(.*)$/s);
 if(verb==="open")return "Opened "+rest.replaceAll('"',"");
 if(verb==="close")return "Closed "+rest.replaceAll('"',"");
 if(verb==="done")return rest.replace(/^"|"$/g,"")||"Done";
 if(verb==="press"&&rest[0]==="#")return "Pressed a button";
 return (words[verb]||line)+(verb==="press"||verb==="type"?" "+rest:"");
};

async function waitReady(){
 for(;;){
  if(stopped)throw "Stopped";
  try{return await invoke("readiness")}
  catch(err){
   err=String(err);
   if(!/Starting|Restarting|did not|exited/.test(err))throw err;
   doing("Getting ready…");
  }
  await new Promise(done=>setTimeout(done,200));
 }
}

let adding=Promise.resolve();
async function submit(task){
 task=task.trim();
 if(!task)return;
 if(busy){
  // Mid-task: it waits for what was said before it.
  rows.push({t:task,s:"waiting"});draw();
  const add=async()=>{
   while(busy&&!stopped){
    try{await invoke("add",{text:task});return}
    catch(err){
     err=String(err);
     if(/hand focus back/.test(err))return;
     if(!/Nothing is running/.test(err)){message(err);return}
    }
    // One task is just ending or the next is just starting.
    await new Promise(r=>setTimeout(r,80));
   }
   if(!stopped)submit(task);
  };
  // One after another, so they arrive in the order they were said.
  adding=adding.then(add);
  return;
 }
 busy=true;stopped=false;preloaded="";
 let rest=[];
 document.body.classList.add("busy");
 $("task").placeholder="Add a message…";
 message("");rows=[{t:task,s:"now"}];doing("Thinking…");
 const start=performance.now();
 const tick=()=>{$("timer").textContent=((performance.now()-start)/1000).toFixed(1)+" s"};
 const timer=setInterval(tick,100);
 let said="", last="Done", ok=false;
 const updates=new Channel();
 updates.onmessage=text=>{
  const i=text.indexOf("|"), kind=text.slice(0,i), body=text.slice(i+1);
  if(kind==="phrases"){
   const known=JSON.parse(body);
   // Said a moment ago and not counted yet: still waiting.
   const extra=rows.slice(-2).filter(r=>r.s==="waiting"&&!known.some(k=>k.t===r.t.slice(0,120)));
   rows=[...known,...extra];draw();return;
  }
  if(kind==="say"){said=body;doing(body);return}
  if(kind==="note"){doing(body);return}
  last=plain(body.slice(2));
  doing(body[0]==="×"?"Trying again…":last);
 };
 try{
  await waitReady();
  await invoke("run",{task,updates});
  ok=true;message(said||last);
 }catch(err){message(String(err))}
 finally{
  rest=await invoke("leftover").catch(()=>[]);
  clearInterval(timer);tick();
  busy=false;document.body.classList.remove("busy");
  $("task").placeholder="Control computer";
  for(const r of rows)if(ok&&r.s==="now")r.s="done";
  draw();
 }
 // After a task that failed, "no wait, Friday" would change whatever it finds.
 if(rest.length&&!ok&&!stopped)for(const t of rest)if(!rows.some(r=>r.t===t))rows.push({t,s:"waiting"});
 draw();
 if(rest.length&&ok&&!stopped){const [first,...more]=rest;const run=submit(first);more.forEach(submit);return run}
 if(document.hasFocus())$("task").focus();
}
$("form").onsubmit=e=>{e.preventDefault();const text=$("task").value;$("task").value="";submit(text)};

// Words that arrive one by one, as speech does; sent at the pause.
let speech=Promise.resolve();
window.spoken=text=>{
 speech=speech.then(async()=>{
  const words=text.split(" ");
  for(let i=1;i<=words.length;i++){hearing=words.slice(0,i).join(" ");draw();await new Promise(r=>setTimeout(r,330))}
  hearing=null;submit(text);
 });
};

$("stop").onclick=()=>{stopped=true;doing("Stopping…");invoke("stop")};
$("hide").onclick=()=>invoke("hide");
// Anywhere but the buttons moves the bar; the text field only while it is empty.
let pressed=null;
document.body.onmousedown=e=>{
 pressed=null;
 if(e.button!==0||e.target.closest("button"))return;
 if(!e.target.closest("input"))invoke("drag");
 else if(!$("task").value)pressed=e;
};
document.body.onmousemove=e=>{
 if(!e.buttons)pressed=null;
 if(pressed&&Math.hypot(e.screenX-pressed.screenX,e.screenY-pressed.screenY)>4){pressed=null;invoke("drag")}
};
// "open Opera and ": that app may start loading while the rest is typed.
let preloaded="";
$("task").oninput=()=>{
 if($("msg").textContent)message("");
 if(busy)invoke("typing",{on:!!$("task").value});
 const text=$("task").value;
 if(busy||!/^\s*(open|mở)\s.+(,| and| then| rồi| và)\s$/i.test(text)||text===preloaded)return;
 preloaded=text;
 invoke("preload",{text}).catch(()=>{});
};
window.onkeydown=e=>{if(e.key==="Escape" && !busy)invoke("hide")};
window.onfocus=()=>{$("task").focus();if(busy)invoke("typing",{on:true})};
draw();
