// node app/ui-test.js
const hear=require("./ui/hear.js"),assert=require("assert");
const S=["facebook","youtube","google","shopee"];
const s=t=>hear(t,S).map(c=>(c.dropped?"~":"")+(c.kind==="open"?`open:${c.name}`:c.kind==="search"?`search:${c.q}@${c.site}`:c.t)+(c.closed?"!":""));
const is=(t,want)=>assert.deepStrictEqual(s(t),want,t+" -> "+JSON.stringify(s(t)));
is("Hello OK can you open Facebook for me and then search for Hanoi",["open:Facebook!","search:Hanoi@facebook"]);
is("Hello OK open Facebook",["open:Facebook"]);
is("Hello OK open Facebook for",["open:Facebook!"]);
is("Hello, OK, open Facebook for me and",["open:Facebook!"]);
is("open Facebook Messenger",["open:Facebook Messenger"]);
is("mở Zalo rồi nhắn cho Ngân",["open:Zalo!","nhắn cho Ngân"]);
is("open Zalo and nhắn cho Ngân là tối nay đi ăn",["open:Zalo!","nhắn cho Ngân là tối nay đi ăn"]);
is("ờ mở YouTube giúp tôi rồi tìm nhạc lofi",["open:YouTube!","search:nhạc lofi@youtube"]);
is("open YouTube and search for salt and pepper",["open:YouTube!","search:salt and pepper@youtube"]);
is("open Facebook no wait open YouTube",["~open:Facebook!","open:YouTube"]);
is("open Facebook, no wait, open YouTube",["~open:Facebook!","open:YouTube"]);
is("open Facebook search for cats and send hi to Mai",["open:Facebook!","search:cats@facebook!","send hi to Mai"]);
is("search for mouse on Shopee",["search:mouse@shopee"]);
is("search for the red button",["search for the red button"]);
is("close Teams and open Zalo",["close Teams!","open:Zalo"]);
is("send hi to Ngan",["send hi to Ngan"]);
is("open it",["open it"]);
is("open Ngan chat",["open Ngan chat"]);
is("open my download folder",["open:download"]);
is("open long folder in D",["open long folder in D"]);
is("don't open Facebook",["don't open Facebook"]);
is("đừng mở Facebook",["đừng mở Facebook"]);
is("hello",[]);is("",[]);
is("Mở Facebook rồi search Hà Nội.",["open:Facebook!","search:Hà Nội@facebook"]);
console.log("hear.js ok");

const Speech=require("./ui/speech.js");
// Each step: "~words" is a live result, anything else is a finished sentence.
async function talk(steps,{busy=false,asked=false,fails=[]}={}){
 const log=[];let clock=0;
 const x=new Speech({hear:(t,site)=>hear(t,S,site),busy:()=>busy,asked:()=>asked,
  open:async c=>{log.push(c.kind==="open"?"open "+c.name:`search ${c.q}@${c.site}`);return !fails.includes(c.name)},
  run:(t,done)=>log.push("run "+t+(done.length?" | done: "+done.join(", "):"")),stop:()=>log.push("STOP"),ignore:t=>log.push("ignored "+t)},()=>clock+=100);
 for(const s of steps){s[0]==="~"?x.interim(s.slice(1)):x.final(s);await x.chain}
 return log;
}
(async()=>{
const t=async(steps,want,o)=>assert.deepStrictEqual(await talk(steps,o),want,steps.join(" / "));
await t(["~Mà","~Mà Facebook","~Mở Facebook rồi","~Mở Facebook rồi search","Mở Facebook rồi search Hà Nội."],["open Facebook","search Hà Nội@facebook"]);
await t(["~open Zalo","~open Zalora"],[]);
await t(["~open Zalo","~open Zalo and","~open Zalo and nhắn cho","Open Zalo and nhắn cho Ngân."],["open Zalo","run nhắn cho Ngân | done: open Zalo"]);
await t(["Open YouTube.","Then search for lofi"],["open YouTube","search lofi@youtube"]);
await t(["~close Teams and open","~close Teams and open Zalo","~close Teams and open Zalo now"],[]);
await t(["Close Teams and open Zalo"],["run Close Teams, then open Zalo"]);
await t(["I think we should open Facebook later","Hôm nay trời đẹp quá"],["ignored I think we should open Facebook later","ignored Hôm nay trời đẹp quá"]);
await t(["a presentation"],["run a presentation"],{asked:true});
await t(["no no, make it smaller","khoan đã, thứ sáu","trời đẹp quá","stop the music"],["run no no, make it smaller","run khoan đã, thứ sáu","ignored trời đẹp quá","run stop the music"],{busy:true});
for(const w of ["Stop.","stop stop","Dừng lại!","OK, dừng lại đi","Hủy"])await t([w],["STOP"],{busy:true});
await t(["open Quarterly thing"],["open Quarterly thing","run open Quarterly thing"],{fails:["Quarterly thing"]});
await t(["open Facebook, no wait, open YouTube"],["open YouTube"]);
await t(["send hi to Mai, no wait, Ngan"],["run send hi to Mai, no wait, Ngan"]);
console.log("speech.js ok");
})().catch(e=>{console.error(e.message,e.actual);process.exit(1)});
