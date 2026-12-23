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
for(const t of ["Activate the voice.","kích hoạt giọng nói","Okay, start the voice call","mute it"])assert(hear(t,S)[0].verb,t);
for(const t of ["The voice is nice","I am activating"])assert(!hear(t,S)[0].verb,t);
is("Mở Facebook rồi search Hà Nội.",["open:Facebook!","search:Hà Nội@facebook"]);
for(const [a,b] of [["send the comment","just send the comments."],["send the comment","Okay, can you send the comment?"],["open the first chat","Okay, open first chat."],["gửi tin này","rồi gửi tin này đi"]])assert(hear.same(a,b),a+" = "+b);
for(const [a,b] of [["scroll down","scroll down"],["zoom in","zoom in"],["make it bigger","make it bigger"],["open new tab","open new tab"],["undo","undo"],["send hi to Mai","send hi to Lan"],["open Facebook","close Facebook"],["send the comment","send the comment to Mai"],["okay","ok"]])assert(!hear.same(a,b),a+" / "+b);
for(const t of ["Okay, thank you.","Oh, yeah. Good.","cảm ơn nhé","Great!"])assert(hear.nice(t),t);
for(const t of ["Good, then open CapCut","thank Mai for me","ok gửi đi",""])assert(!hear.nice(t),t);
is("make it smaller, like a 50%",["make it smaller, like a 50%"]);
console.log("hear.js ok");

const Speech=require("./ui/speech.js");
// Each step: "~words" is a live result, anything else is a finished sentence.
async function talk(steps,{busy=false,starts=false,recent=false,asked=false,fails=[]}={}){
 const log=[];let clock=0,timer=null;
 const x=new Speech({hear:(t,site)=>hear(t,S,site),busy:()=>busy,asked:()=>asked,recent:()=>recent,from:t=>hear.from(t,S),nice:hear.nice,
  open:async c=>{log.push(c.kind==="open"?"open "+c.name:`search ${c.q}@${c.site}`);return !fails.includes(c.name)},
  run:(t,done,maybe)=>{if(starts)busy=true;log.push((maybe?"maybe ":"run ")+t+(done.length?" | done: "+done.join(", "):""))},later:(fn)=>{timer=fn;return()=>{timer=null}},stop:()=>log.push("STOP")},()=>clock+=100);
 for(const s of steps){if(s==="..."){timer?.();await x.chain;continue}s[0]==="~"?x.interim(s.slice(1)):x.final(s);await x.chain}
 return log;
}
(async()=>{
const t=async(steps,want,o)=>assert.deepStrictEqual(await talk(steps,o),want,steps.join(" / "));
await t(["~Mà","~Mà Facebook","~Mở Facebook rồi","~Mở Facebook rồi search","Mở Facebook rồi search Hà Nội."],["open Facebook","search Hà Nội@facebook"]);
await t(["~open Zalo","~open Zalora"],[]);
await t(["~open Zalo","~open Zalo and","~open Zalo and nhắn cho","Open Zalo and nhắn cho Ngân."],["open Zalo","run nhắn cho Ngân | done: open Zalo"]);
await t(["Open YouTube.","Then search for lofi"],["open YouTube","search lofi@youtube"]);
await t(["~close Teams and open","~close Teams and open Zalo","~close Teams and open Zalo now"],["run close Teams","open Zalo"]);
await t(["Close Teams and open Zalo"],["run Close Teams, then open Zalo"]);
await t(["I think we should open Facebook later","Hôm nay trời đẹp quá"],["maybe I think we should open Facebook later","maybe Hôm nay trời đẹp quá"]);
await t(["Okay, brighten the screen for me."],["maybe Okay, brighten the screen for me."]);
await t(["a presentation"],["run a presentation"],{asked:true});
await t(["no no, make it smaller","khoan đã, thứ sáu","trời đẹp quá","stop the music"],["run no no, make it smaller","run khoan đã, thứ sáu","run trời đẹp quá","run stop the music"],{busy:true});
for(const w of ["Stop.","stop stop","Dừng lại!","OK, dừng lại đi","Hủy"])await t([w],["STOP"],{busy:true});
await t(["open Quarterly thing"],["open Quarterly thing","run open Quarterly thing"],{fails:["Quarterly thing"]});
await t(["open Facebook, no wait, open YouTube"],["open YouTube"]);
await t(["send hi to Mai, no wait, Ngan"],["run send hi to Mai, no wait, Ngan"]);
// Said while a task runs: always the planner's decision.
const B={busy:true};
for(const w of ["Okay, I want a duplicate of it and then make the second one smaller.","No, I mean you should type my phone number.","And type hello for me."])await t([w],["run "+w],B);
await t(["ok.","uh","Okay, thank you.","Oh, yeah. Good."],[],B);
await t(["Thank you."],[]);
await t(["Good."],["run Good"],{asked:true});
// Small talk first, then the request.
await t(["Okay, that's not a big deal. Remove my Facebook and VNExpress tabs on Edge."],["run Remove my Facebook and VNExpress tabs on Edge"]);
await t(["Thank you. Now close all the Facebook and VNExpress tab on Edge."],["run close all the Facebook and VNExpress tab on Edge"]);
await t(["Cool. Now remove that Notepad."],["run remove that Notepad"]);
await t(["He was late. The weather was bad."],["maybe He was late. The weather was bad."]);
// Right after a task, "and ..." goes on with it.
await t(["And comment that her song her song is the best."],["run comment that her song her song is the best"]);
await t(["And the second one too"],["maybe And the second one too"]);
await t(["And the second one too"],["run the second one too"],{recent:true});
// A name heard in pieces.
await t(["~open YouTube and","~open YouTube and","Open Ash."],["open YouTube","open Ash"],{fails:["Ash"]});
await t(["~open third","~open third","Open third post."],["open third","open third post","run open third post"],{fails:["third","third post"]});
// Each part starts when the next one begins; the rest follows in order.
const S1={starts:true};
await t(["~open a blank page, then add","~open a blank page, then add a duck","Open a blank page, then add a duck image into that blank page."],["run open a blank page","run add a duck image into that blank page"],S1);
await t(["~open the Notepad on this machine and type","~open the Notepad on this machine and type hello","open the Notepad on this machine and type hello for me"],["run open the Notepad on this machine","run type hello"],S1);
await t(["~open Zalo and open","~open Zalo and open Notepad and type","~open Zalo and open Notepad and type hi","Open Zalo and open Notepad and type hi."],["open Zalo","open Notepad","run type hi | done: open Zalo, open Notepad"],S1);
await t(["~make it bigger and then add","~make it bigger and then add a cat","make it bigger and then add a cat"],["run make it bigger","run add a cat"],B);
await t(["~I want a duplicate of it and then make","~I want a duplicate of it and then make the","I want a duplicate of it and then make the second one smaller"],["run I want a duplicate of it","run make the second one smaller"],S1);
await t(["~tạo trang mới rồi thêm","~tạo trang mới rồi thêm hình","Tạo trang mới rồi thêm hình con vịt."],["run tạo trang mới","run thêm hình con vịt"],S1);
// Sending waits for the whole sentence, and so does what may be a correction.
await t(["~send hi to Mai and then open","~send hi to Mai and then open Zalo"],[],S1);
await t(["~no, type bye and then close","~no, type bye and then close it"],[],B);
// Heard differently at the end.
await t(["~add a dark image and then zoom","~add a dark image and then zoom in","Add a duck image and then zoom in."],["run add a dark image","run no, I mean Add a duck image, then zoom in"],S1);
// Not running.
await t(["No, I mean type my phone number."],["run No, I mean type my phone number."]);
await t(["Okay, I want a duplicate of it."],["run I want a duplicate of it"]);
await t(["ý tôi là gõ số khác"],["run ý tôi là gõ số khác"]);
await t(["tôi muốn mở Zalo"],["open Zalo"]);
await t(["you should see this","tôi thấy cũng được"],["maybe you should see this","maybe tôi thấy cũng được"]);
// Not finished yet: it waits for the rest, or a moment.
await t(["Nhắn mọi người là tôi sẽ sắp lịch vào","thứ sáu tuần sau"],["run Nhắn mọi người là tôi sẽ sắp lịch vào thứ sáu tuần sau"]);
await t(["Type a letter for..."],[]);
await t(["Type a letter for...","..."],["run Type a letter for"]);
await t(["Type a letter for","stop"],["STOP"]);
await t(["open Quarterly thing"],["open Quarterly thing","run open Quarterly thing"],{fails:["Quarterly thing"]});
await t(["~open Foo bar and type","~open Foo bar and type hi and then zoom","~open Foo bar and type hi and then zoom in","open Foo bar and type hi and then zoom in"],["open Foo bar","run open Foo bar, then type hi","run zoom in"],{fails:["Foo bar"],starts:true});
console.log("speech.js ok");
})().catch(e=>{console.error(e.message,e.actual);process.exit(1)});
