const {invoke,Channel}=window.__TAURI__.core;
const $=id=>document.getElementById(id);
let busy=false, stopped=false;

// What was said, phrase by phrase: {t: text, s: waiting|now|done|skipped|hearing}
let rows=[], step="", hearing=null;
const marks={ignored:"?",done:"✓",now:"▸",waiting:"·",skipped:"–",hearing:"…"};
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
  if(r.s==="ignored"){li.title="Not a command, so nothing was done. Click to do it.";li.onclick=()=>{rows=rows.filter(x=>x!==r);submit(r.t)}}
  add("b",marks[r.s]);add("span",r.t+(times.get(r.t)>1?"  ×"+times.get(r.t):""));if(r.s==="now"&&busy)add("i",step);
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

// When a task last ended with something said, maybe a question.
let asked=-1e9, ended=-1e9;
// Said again before it was done: counted on its row, not done twice.
let times=new Map();
let adding=Promise.resolve();
async function submit(task,done=[]){
 task=task.trim();
 if(!task)return;
 if(busy){
  const twin=rows.find(r=>(r.s==="now"||r.s==="waiting")&&hear.same(r.t,task));
  if(twin){times.set(twin.t,(times.get(twin.t)||1)+1);draw();return}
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
 busy=true;stopped=false;preloaded="";times=new Map();
 let rest=[];
 document.body.classList.add("busy");
 $("task").placeholder="Add a message…";
 message("");rows=[...done.map(t=>({t,s:"done"})),{t:task,s:"now"}];doing("Thinking…");
 const start=performance.now();
 const tick=()=>{$("timer").textContent=((performance.now()-start)/1000).toFixed(1)+" s"};
 const timer=setInterval(tick,100);
 let said="", last="Done", ok=false;asked=-1e9;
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
  await invoke("run",{task,done,updates});
  ok=true;message(said||last);if(said)asked=performance.now();
 }catch(err){message(String(err))}
 finally{
  rest=await invoke("leftover").catch(()=>[]);
  clearInterval(timer);tick();
  busy=false;ended=performance.now();document.body.classList.remove("busy");
  // Said once more just as it was done: that is not a second request.
  const last=rows.findLast(r=>r.s==="now"||r.s==="done");
  if(ok&&last)rest=rest.filter(t=>!hear.same(t,last.t));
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
// Spoken words (Windows dictation, Win + H) are acted on while they are said.
// What only opens something starts at once, behind the bar; the rest needs the
// keyboard, which the bar holds until the user has finished.
const NAME_MS=500, SEARCH_MS=1500, END_MS=3000, MORE_MS=6000; // Win + H itself can pause for 2.8 s
const RECENT_MS=60000;
const box=$("task");
let searchable=[], early=[], lastKey=-1e9, lastWord=0, listening=0;
invoke("searchable").then(s=>searchable=s,()=>{});
const note=line=>{invoke("note",{line}).catch(()=>{})};
const id=c=>(c.kind+" "+(c.name||c.q+"@"+c.site)).toLowerCase();
const forget=()=>{clearTimeout(listening);early=[]};
const begin=c=>{
 const e={id:id(c),t:c.t,s:"now"};
 early.push(e);rows=early;message("");draw();
 note(`heard ${early.length} ${c.kind}, words=${box.value.trim().split(/\s+/).length}`);
 e.ready=invoke("hear",c.kind==="open"?{name:c.name}:{name:c.site,search:c.q})
  .then(()=>{e.s="done"},()=>{e.s="failed"}).then(()=>{rows=early.filter(e=>e.s!=="failed");if(!busy)draw()});
};
const listen=()=>{
 clearTimeout(listening);
 const text=box.value, quiet=performance.now()-lastWord;
 if(!text.trim())return;
 let next=/(?:and|then|rồi|và|sau đó|,)\s*$/iu.test(text)?MORE_MS:END_MS;
 if(quiet>=next){note("sent at the pause");finish();return}
 if(!busy)for(const c of hear(text,searchable)){
  if(c.dropped||early.some(e=>e.id===id(c)))continue;
  if(c.kind==="other")break; // it comes first, and it waits
  const need=c.closed?0:c.kind==="open"?NAME_MS:SEARCH_MS;
  if(quiet<need){next=Math.min(next,need);break}
  begin(c);
 }
 listening=setTimeout(listen,Math.max(20,next-quiet+5));
};
// The user is done: what is left goes to the brain, with what already happened.
const finish=async()=>{
 const text=box.value, began=early;
 forget();box.value="";
 if(!began.length)return submit(text);
 await Promise.all(began.map(e=>e.ready));
 const done=began.filter(e=>e.s==="done"), all=hear(text,searchable);
 const ran=c=>done.some(e=>e.id===id(c));
 // "send hi to Mai, no wait, Friday": only the brain can tell what changed.
 const unclear=all.some((c,i)=>c.dropped&&(c.kind==="other"||!all[i+1]||all[i+1].kind==="other"));
 const rest=unclear?text:all.filter(c=>!c.dropped&&!ran(c)).map(c=>c.t).join(", then ");
 if(rest)return submit(rest,done.map(e=>e.t));
 rows=done.map(({t,s})=>({t,s}));draw();
};
$("form").onsubmit=e=>{e.preventDefault();finish()};

// Tests only: words that arrive in the box the way dictation puts them there.
window.spoken=async text=>{
 const words=text.split(" ");
 box.value="";forget();
 for(const w of words){
  if(/^\[\d+\]$/.test(w)){await new Promise(r=>setTimeout(r,+w.slice(1,-1)));continue} // [2800]: a pause
  box.value+=(box.value?" ":"")+w;
  box.dispatchEvent(new InputEvent("input",{inputType:"insertCompositionText",data:w}));
  note(`word ${w.length}`);
  await new Promise(r=>setTimeout(r,330));
 }
};

// SkyAgent's own microphone (mic.js); what runs is decided in speech.js.
const trim=()=>{rows=rows.slice(-6);draw()};
const speechIn=new Speech({
 hear:(text,site)=>hear(text,searchable,site),
 busy:()=>busy,
 asked:()=>performance.now()-asked<RECENT_MS,
 recent:()=>performance.now()-ended<15000,
 from:text=>hear.from(text,searchable),
 nice:hear.nice,
 open:async c=>{
  if(busy)return false;
  const r={t:c.t,s:"now"};
  rows=rows.filter(r=>r.s==="done").slice(-2);rows.push(r);message("");draw();
  try{await invoke("hear",{...(c.kind==="open"?{name:c.name}:{name:c.site,search:c.q}),front:true});r.s="done"}
  catch{rows=rows.filter(x=>x!==r)}
  if(!busy)draw();
  return r.s==="done";
 },
 run:(text,done)=>submit(text,done),
 stop:()=>{if(busy)$("stop").onclick();else{rows=[];draw()}},
 note:(what,text)=>{invoke("log_heard",{line:what+": "+text}).catch(()=>{})},
 ignore:text=>{speechIn.h.note("not a request",text);rows=rows.filter(r=>r.s!=="ignored");rows.push({t:text,s:"ignored"});trim()},
});
window.heard=m=>{
 if(m.type==="interim"){hearing=m.text;speechIn.interim(m.text);draw()}
 else if(m.type==="final"){hearing=null;speechIn.final(m.text);draw()}
 else if(m.type==="quiet"||m.type==="off"){hearing=null;speechIn.quiet();draw()}
 else if(m.type==="problem")message(m.text);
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
// Typed on the keyboard: a real key comes just before the text changes.
box.addEventListener("keydown",e=>{if(e.code)lastKey=performance.now()});
$("task").oninput=e=>{
 box.scrollLeft=box.scrollWidth; // the newest words stay in sight
 const now=performance.now();
 clearTimeout(listening);
 if(!box.value.trim())early=[];
 else if(now-lastKey>150&&!/^(insertFrom|delete|history)/.test(e.inputType||"")){
  lastWord=now;
  if(busy)invoke("typing",{on:true});
  if($("msg").textContent)message("");
  listen();return;
 }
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
