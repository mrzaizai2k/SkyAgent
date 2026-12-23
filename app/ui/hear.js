// Finds finished commands in words that are still being said. No side effects.
// Only `open` and `search` may run early; everything else is left as said.
(root=>{
const B="(?<![\\p{L}\\p{N}])", E="(?![\\p{L}\\p{N}])";
const VERB="open|mở|launch|search|look up|find|tìm(?: kiếm)?|close|đóng|tắt|bật|turn|play|phát|pause|stop|click|bấm|nhấn|press|type|gõ|write|viết|send|gửi|nhắn|reply|trả lời|say|text|message|call|gọi|copy|paste|move|delete|xóa|xoá|remove|create|tạo|make|add|thêm|scroll|cuộn|go|vào|show|check|xem|read|đọc|download|tải|upload|save|lưu|change|đổi|set|switch|chuyển|rename|import|zoom|wait|duplicate|undo|redo|select|chọn|drag|resize|rotate|put|sửa|comment|like (?:this|that|it|the|his|her)|share|split|cut|bình luận|chia|cắt|activate|deactivate|enable|disable|start|run|resume|continue|restart|record|mute|unmute|hang up|join|refresh|reload|clear|minimi[sz]e|maximi[sz]e|submit|post|kích hoạt|khởi động|chạy|ghi âm|tiếp tục|đăng";
// Command words that are not also part of a name ("Downloads", "Play Store").
const NEXT="open|mở|search|find|tìm|close|đóng|click|bấm|type|gõ|send|gửi|nhắn|scroll|cuộn";
const FILL="hello|hi|hey|alo|ok(?:ay)?|uh+|um+|hm+|er+|oh|ah|so|well|please|now|ờ|à|ừ|ơ|rồi|and|then|và|sau đó|(?:can|could|would|will) you(?: please)?|i (?:want|need) (?:you )?to|you (?:should|need to|have to)|(?:tôi|mình|em|anh) (?:muốn|cần)(?: bạn)?(?= (?:VERB))|bạn hãy|help me(?: to)?|giúp (?:tôi|mình|em|anh)|hãy|skyagent|sky agent";
const NO="no,? (?:no|wait)|(?:no|không)(?=\\s*,)|i mean(?:t)?|ý (?:tôi|mình|em|anh) là|wait|hold on|actually|never ?mind|không phải|khoan(?: đã)?|à không|nhầm(?: rồi)?|thôi";
const re=(s,f="iu")=>new RegExp(s.replaceAll("(?:VERB)",`(?:${VERB})`),f);
// A wish is a request too, also without a command word: "I want a duplicate of it".
const wish=re(`^(?:[\\s,.…!?]*(?:ok(?:ay)?|uh+|um+|so|well|now|and|then|please|ờ|à|ừ|rồi|và)${E})*[\\s,.…!?]*(?:i (?:want|need)|(?:tôi|mình|em|anh) (?:muốn|cần))${E}`);
const lead=re(`^(?:[\\s,.…!?]*(?:${FILL})${E})*[\\s,.…!?]*`);
const tail=re(`[\\s,.…!?]*(?:${B}(?:for me|please|now|giúp (?:tôi|mình|em|anh)|cho (?:tôi|mình|em|anh)|đi|nhé|nha|and|then|rồi|và|sau đó)${E}[\\s,.…!?]*)+$`);
// A joint counts only when a new command follows, so "salt and pepper" stays whole.
const joint=re(`(?:[\\s,.;…!?]+|${B})(?:(?:and then|and|then|rồi|và|sau đó)${E}[\\s,]*)+(?=(?:(?:${FILL})${E}[\\s,]*)*(?:${VERB})${E})|[,.;…!?]+\\s*(?=(?:(?:${FILL})${E}[\\s,]*)*(?:${VERB})${E})`,"giu");
const fix=re(`[\\s,.…]*${B}(?:${NO})${E}[\\s,.…]*`,"giu");
const open=re(`^(?:open|mở|launch)\\s+(.+)$`);
// What can follow a name but is never part of one: the name is complete.
const after=re(`[,.;…!?]+(?:\\s|$)|\\s+(?:and|then|rồi|và|sau đó|for|cho|please|giúp|đi|nhé|nha|${NEXT})${E}`);
const vague=re(`^(?:it|this|that|them|a|an|new|tab|window|file|link|nó|cái|cái này)${E}|${B}(?:in|on|with|from|at|trong|trên|ở|bằng|tab|window|file|chat|message|thread|link|settings?)${E}`);
const search=re(`^(?:search|look up|tìm(?: kiếm)?)(?:\\s+(?:for|about|về))?\\s+(.+)$`);
const place=re(`\\s+(?:on|in|trên|ở)\\s+(\\S+(?:\\s+\\S+)?)$`);
const bare=s=>s.replace(/[\s,.;…!?]+$/u,"");
const verb=re(`^(?:${VERB}|launch)${E}`);
const clean=s=>s.replace(/\s+/g," ").trim();

// {t: words, kind: open|search|other, name|q+site, closed: nothing said later can change it, dropped}
function hear(text,searchable=[],site=""){
 const parts=[];
 let from=0;
 const cuts=[];
 for(const m of text.matchAll(joint))cuts.push([m.index,m.index+m[0].length,false]);
 for(const m of text.matchAll(fix))if(m[0].trim())cuts.push([m.index,m.index+m[0].length,true]);
 cuts.sort((a,b)=>a[0]-b[0]||b[1]-a[1]);
 let sorry=false;
 for(const [a,b,no] of cuts){
  if(a<from){if(no)sorry=true;from=Math.max(from,b);continue}
  parts.push({raw:text.slice(from,a),ended:true,sorry,undone:no});
  from=b;sorry=no;
 }
 parts.push({raw:text.slice(from),ended:false,sorry,undone:false});
 const out=[];
 for(const p of parts){
  const said=p.raw.replace(lead,"");
  const t=bare(clean(said.replace(tail,"")));
  if(!t){if(p.undone&&out.length)out.at(-1).dropped=true;continue}
  const one={t,verb:verb.test(t)||wish.test(p.raw),kind:"other",closed:p.ended,dropped:p.undone,sorry:p.sorry};
  let m;
  if(m=clean(said).match(open)){
   const end=m[1].match(after);
   let name=bare(clean((end?m[1].slice(0,end.index):m[1]).replace(tail,""))).replace(/^(?:the|my|cái)\s+/iu,"").replace(/\s+(?:app|application|website|folder)$/iu,"");
   // "open Facebook search for cats", said without a joint: two commands.
   const more=end&&clean(m[1].slice(end.index).replace(tail,"")).replace(lead,"").replace(/^(?:for|cho)$/iu,"");
   if(name&&name.split(" ").length<=4&&!vague.test(name)){
    one.kind="open";one.name=name;one.t=clean("open "+name);
    if(end)one.closed=true;
    site=searchable.includes(name.toLowerCase())?name.toLowerCase():"";
    out.push(one);
    if(more){
     const rest=hear(more,searchable).map(r=>({...r,closed:r.closed||p.ended,dropped:r.dropped||p.undone}));
     for(const r of rest){if(r.kind==="other"&&site)search_on(r,site,searchable);out.push(r)}
    }
    continue;
   }
   site="";
  }else search_on(one,site,searchable);
  out.push(one);
 }
 return out;
}
function search_on(one,site,searchable){
 const m=one.t.match(search);
 if(!m)return;
 let q=m[1], on=q.match(place), where=on&&on[1].toLowerCase();
 if(where&&searchable.includes(where)){q=q.slice(0,on.index);site=where}
 if(!site||!q||q.length>120||/^(?:it|this|that|nó)$/iu.test(q))return;
 one.kind="search";one.q=q;one.site=site;
}
// "send the comment" and "Okay, can you just send the comments?" ask for one thing.
const SMALL=re(`${B}(?:ok|okay|oh|yeah|yes|so|just|please|now|and|then|also|can|could|would|will|you|the|a|an|this|that|these|those|for|me|to|i|want|need|rồi|và|giúp|hãy|bạn|tôi|mình|em|anh|cái|đi|nhé|nha|với)${E}`,"giu");
// What people really say twice because they want it twice.
const TWICE=re(`${B}(?:scroll|zoom|next|previous|back|forward|undo|redo|bigger|smaller|larger|louder|quieter|higher|lower|faster|slower|more|less|again|another|new|duplicate|press|click|skip|volume|cuộn|tiếp|nữa|lại|thêm|mới|hoàn tác|nhân đôi|bấm|nhấn|to hơn|nhỏ hơn|tăng|giảm)${E}`);
const core=t=>t.toLowerCase().replace(SMALL," ").match(/[\p{L}\p{N}]+/gu)?.map(w=>w.length>3?w.replace(/s$/,""):w).join(" ")||"";
hear.same=(a,b)=>{const x=core(a);return !!x&&x===core(b)&&!TWICE.test(a)&&!TWICE.test(b)};
// Said to be polite, and nothing to do.
const NICE="ok(?:ay)?|oh|ah|uh+|um+|yeah|yep|thanks(?: a lot)?|thank you(?: (?:so|very) much)?|great(?: job)?|good(?: job)?|nice|cool|perfect|awesome|alright|all right|got it|well done|cảm ơn(?: (?:bạn|em|nhé|nha|nhiều))*|tốt(?: lắm)?|được rồi|hay quá|ổn(?: rồi)?|ừ|ờ|à";
const nice=re(`^[\\s,.…!?]*(?:(?:${NICE})${E}[\\s,.…!?]*)+`);
hear.nice=t=>{const m=t.match(nice);return !!m&&m[0].length===t.length};
// From the first sentence that asks for something: "That's fine. Remove my tabs."
hear.from=(t,...more)=>{
 const s=t.split(/(?<=[.!?…])\s+/u);
 for(let i=0;i<s.length;i++){
  const c=hear(s[i],...more)[0];
  if(c&&(c.verb||c.sorry))return s.slice(i).join(" ");
 }
 return "";
};
root.hear=hear;
if(typeof module!=="undefined")module.exports=hear;
})(typeof window==="undefined"?globalThis:window);
