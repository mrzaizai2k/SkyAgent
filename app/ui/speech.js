// What to do with words from SkyAgent's own microphone. The mic is always on,
// so with no task running only sentences that start with a command run.
// h: hear(text,site), busy(), asked(), open(command)->Promise<bool>,
//    run(text,done), stop(), ignore(text)
(root=>{
const ALONE=/^(?:(?:ok(?:ay)?|hey|please|uh+|um+|ờ|à)[\s,.!]+)*(?:stop(?:[\s,.!]+stop)*|stop it|dừng(?: lại)?(?:[\s,.!]+dừng(?: lại)?)*|hủy|huỷ|cancel)(?:[\s,.!]+(?:please|đi|ngay))*[\s,.!]*$/iu;
const RECENT=60000;
const id=c=>(c.kind+" "+(c.name||(c.q?c.q+"@"+c.site:c.t))).toLowerCase();
class Speech{
 constructor(h,now=()=>performance.now()){this.h=h;this.now=now;this.chain=Promise.resolve();this.opened=[];this.site="";this.siteAt=-1e9;this.fresh()}
 fresh(){this.before=[];this.fired=[]}
 parse(text){return this.h.hear(text,this.now()-this.siteAt<RECENT?this.site:"")}
 fire(i,c){
  const f={id:id(c),c,ok:false};
  this.fired[i]=f;
  if(c.kind==="open"||c.site){this.site=(c.site||c.name).toLowerCase();this.siteAt=this.now()}
  this.chain=this.chain.then(async()=>{
   f.ok=await this.h.open(c);
   if(f.ok)this.opened.push({t:c.t,at:this.now()});
  });
 }
 // Words that may still change: only opening something, and only when two
 // results in a row agree.
 interim(text){
  const cmds=this.parse(text), ids=cmds.map(id);
  if(!this.h.busy())for(const [i,c] of cmds.entries()){
   if(this.fired[i])continue;
   if(c.dropped||c.kind==="other"||this.before[i]!==ids[i]||c.kind==="search"&&!c.closed)break;
   this.fire(i,c);
  }
  this.before=ids;
 }
 final(text){
  text=text.trim();
  if(ALONE.test(text)){this.fresh();this.opened=[];this.h.stop();return}
  const cmds=this.parse(text), fired=this.fired;
  this.fresh();
  if(!cmds.length)return;
  const sorry=cmds.some(c=>c.sorry||c.dropped);
  if(this.h.busy()&&!fired.length){
   if(sorry||cmds[0].verb)this.h.run(text,[]);else this.h.ignore(text);
   return;
  }
  if(!cmds[0].verb&&!fired.length&&!this.h.asked()){this.h.ignore(text);return}
  // "send hi to Mai, no wait, Friday": only the brain can tell what changed.
  const unclear=cmds.some((c,i)=>c.dropped&&(c.kind==="other"||!cmds[i+1]||cmds[i+1].kind==="other"));
  const left=[];
  for(const [i,c] of cmds.entries()){
   const f=fired[i]||fired.find(f=>f&&f.id===id(c));
   // The final words may spell a search better; it is not done twice for that.
   if(f&&(f.id===id(c)||c.kind==="search"&&f.c.kind==="search")){left.push(f);continue}
   if(c.dropped)continue;
   if(!unclear&&c.kind!=="other"&&!left.some(x=>!x.c)){this.fire(i,c);left.push(this.fired[i]);continue}
   left.push({t:c.t});
  }
  this.fired=[];
  this.chain=this.chain.then(()=>{
   const rest=unclear?text:left.filter(x=>!x.ok).map(x=>x.t||x.c.t).join(", then ");
   if(!rest)return;
   const done=this.opened.filter(o=>this.now()-o.at<RECENT).map(o=>o.t).slice(-8);
   this.opened=[];
   this.h.run(rest,done);
  });
 }
}
root.Speech=Speech;
if(typeof module!=="undefined")module.exports=Speech;
})(typeof window==="undefined"?globalThis:window);
