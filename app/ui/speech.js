// What to do with words from SkyAgent's own microphone. The mic is always on,
// so with no task running a sentence that plainly asks for something runs, and
// any other goes to the planner as "maybe": it does it, or says it was not for it.
// h: hear(text,site), busy(), asked(), open(command)->Promise<bool>,
//    run(text,done,maybe), stop(), note(what,text)?, later(fn,ms)?,
//    recent()?: a task ended a moment ago, from(text)?, nice(text)?
(root=>{
const ALONE=/^(?:(?:ok(?:ay)?|hey|please|uh+|um+|ờ|à)[\s,.!]+)*(?:stop(?:[\s,.!]+stop)*|stop it|dừng(?: lại)?(?:[\s,.!]+dừng(?: lại)?)*|hủy|huỷ|cancel)(?:[\s,.!]+(?:please|đi|ngay))*[\s,.!]*$/iu;
// Hard to take back, so these wait for the end of the sentence.
const LATE=/(?<![\p{L}\p{N}])(?:send|gửi|nhắn|reply|trả lời|text|message|call|gọi|delete|xóa|xoá|remove|post|đăng|publish|submit|buy|mua|order|đặt|pay|thanh toán|chuyển khoản|say|tell|bảo)(?![\p{L}\p{N}])/iu;
// A sentence does not end here: the speaker is thinking.
const HANGS=/(?<![\p{L}\p{N}])(?:vào|cho|là|rằng|của|với|và|để|to|for|and|then|the|a|an|with|of)[\s,.…]*$/iu;
// "And comment that ..." right after a task goes on with it.
const GOES_ON=/^[\s,.]*(?:and|then|also|rồi|và|xong|sau đó)(?![\p{L}\p{N}])/iu;
const RECENT=60000, HANG_MS=2500;
const id=c=>(c.kind+" "+(c.name||(c.q?c.q+"@"+c.site:c.t))).toLowerCase();
class Speech{
 constructor(h,now=()=>performance.now()){
  this.h=h;this.now=now;this.chain=Promise.resolve();this.opened=[];this.failed=[];this.site="";this.siteAt=-1e9;
  this.later=h.later||((fn,ms)=>{const t=setTimeout(fn,ms);return()=>clearTimeout(t)});
  this.held="";this.unhold=()=>{};this.fresh();
 }
 fresh(){this.before=[];this.fired=[]}
 parse(text){return this.h.hear(text,this.now()-this.siteAt<RECENT?this.site:"")}
 whole(text){return this.held?this.held+" "+text:text}
 send(text,maybe=false){
  const done=this.opened.filter(o=>this.now()-o.at<RECENT).map(o=>o.t).slice(-8);
  this.opened=[];
  // What did not open by itself comes first.
  const before=this.failed.map(f=>{f.ok=true;return f.c.t});this.failed=[];
  this.h.run([...before,text].filter(Boolean).join(", then "),this.h.busy()?[]:done,maybe&&!before.length);
 }
 // instead: what was opened for these words before they were heard in full.
 fire(i,c,instead){
  const f={id:id(c),c,ok:false,told:this.h.busy()};
  this.fired[i]=f;
  this.h.note?.("started while speaking",c.t);
  if(c.kind==="open"||c.site){this.site=(c.site||c.name).toLowerCase();this.siteAt=this.now()}
  this.chain=this.chain.then(async()=>{
   if(instead)this.failed=this.failed.filter(x=>x!==instead);
   if(c.kind==="other"||this.h.busy()){f.ok=true;this.send(c.t);return}
   f.ok=await this.h.open(c);
   if(f.ok)this.opened.push({t:c.t,at:this.now()});
   else if(instead?.ok)f.ok=true; // the first name was right, this one is nothing
   else this.failed.push(f);
  });
 }
 // Words that may still change: a command starts once the next one has begun
 // ("open" as soon as its name is complete), when two results in a row agree.
 interim(text){
  this.unhold();
  const cmds=this.parse(this.whole(text)), ids=cmds.map(id), busy=this.h.busy();
  const sorry=cmds.some(c=>c.sorry||c.dropped);
  for(const [i,c] of cmds.entries()){
   if(this.fired[i])continue;
   if(c.dropped||this.before[i]!==ids[i])break;
   if(c.kind==="other"||busy){if(sorry||!c.closed||!c.verb||LATE.test(c.t))break}
   else if(c.kind==="search"&&!c.closed)break;
   this.fire(i,c);
  }
  this.before=ids;
 }
 // Nothing more is coming for now.
 quiet(){if(this.held)this.final("",true);else this.fresh()}
 final(text,now=false){
  text=text.trim();this.unhold();
  if(ALONE.test(text)){this.fresh();this.held="";this.opened=[];this.failed=[];this.h.stop();return}
  text=this.whole(text).trim();this.held="";
  if(!now&&HANGS.test(text)&&this.parse(text).length){
   this.held=text.replace(/[\s,.…]+$/u,"");
   this.unhold=this.later(()=>this.final("",true),HANG_MS);
   return;
  }
  const fired=this.fired;
  if(!fired.length&&!this.h.asked()&&this.h.nice?.(text)){this.fresh();return}
  // Small talk before the request: "That's fine. Now remove my tabs."
  if(!fired.length&&!this.h.busy()&&!this.h.asked()&&!this.parse(text)[0]?.verb)text=this.h.from?.(text)||text;
  const cmds=this.parse(text);
  this.fresh();
  if(!cmds.length)return;
  if(!fired.length){
   if(this.h.busy()){this.chain=this.chain.then(()=>this.send(text));return}
   if(!cmds[0].verb&&!cmds.some(c=>c.sorry||c.dropped)&&!this.h.asked()&&!(GOES_ON.test(text)&&this.h.recent?.())){
    // No command word found: the planner decides, not a list of words.
    this.h.note?.("maybe a request",text);
    this.chain=this.chain.then(()=>this.send(text,true));return;
   }
  }
  // "send hi to Mai, no wait, Friday": only the brain can tell what changed.
  const unclear=cmds.some((c,i)=>c.dropped&&(c.kind==="other"||!cmds[i+1]||cmds[i+1].kind==="other"))
   ||cmds[0].sorry&&cmds[0].kind==="other";
  const left=[];
  for(const [i,c] of cmds.entries()){
   const f=fired.find(f=>f&&f.id===id(c))||fired[i];
   // The final words may spell a search better; it is not done twice for that.
   if(f&&(f.id===id(c)||c.kind==="search"&&f.c.kind==="search")){left.push(f);continue}
   if(c.dropped)continue;
   // Started with words that turned out different.
   if(f&&(f.c.kind==="other"||f.told)){left.push({t:"no, I mean "+c.t});continue}
   if(!unclear&&c.kind!=="other"&&!left.some(x=>!x.c)){this.fire(i,c,f);left.push(this.fired[i]);continue}
   left.push({t:c.t});
  }
  this.fired=[];
  this.chain=this.chain.then(()=>{
   // What failed to open is in here too, in its place.
   const rest=unclear?text:left.filter(x=>!x.ok).map(x=>x.t||x.c.t).join(", then ");
   this.failed=[];
   if(rest)this.send(rest);
  });
 }
}
root.Speech=Speech;
if(typeof module!=="undefined")module.exports=Speech;
})(typeof window==="undefined"?globalThis:window);
