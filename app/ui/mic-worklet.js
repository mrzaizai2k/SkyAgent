// 0.1 s pieces of 16 kHz, 16-bit sound.
registerProcessor("mic",class extends AudioWorkletProcessor{
 constructor(){super();this.a=new Int16Array(1600);this.n=0}
 process([[x]]){
  if(x)for(const v of x){
   this.a[this.n++]=Math.max(-1,Math.min(1,v))*32767;
   if(this.n===1600){this.port.postMessage(this.a.buffer,[this.a.buffer]);this.a=new Int16Array(1600);this.n=0}
  }
  return true;
 }
});
