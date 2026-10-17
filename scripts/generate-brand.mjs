#!/usr/bin/env node
// Rebuild Fay's vector artwork, native UI sprite and macOS icon with Node.js + sharp.
import { mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import * as B from './brand-brush.mjs';
const require = createRequire(import.meta.url);
const sharp = require('sharp');
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const asset = path.join(root, 'assets/brand');
const work = path.join(root, 'work/brand');
const outputs = path.join(root, 'outputs');
await Promise.all([asset, work, outputs].map(p => mkdir(p, {recursive:true})));
const ACCENT = '#D8835F';
const INK = '#111111';
const h = (tag, props, ...children) => `<${tag}${Object.entries(props || {}).map(([k,v]) => ` ${k}="${v}"`).join('')}>${children.flat(Infinity).filter(x => x != null).join('')}</${tag}>`;
const bez = (p, n = 28) => Array.from({length:n+1}, (_,i) => {
 const t=i/n,u=1-t;
 return [0,1].map(a => u*u*u*p[0][a] + 3*u*u*t*p[1][a] + 3*u*t*t*p[2][a] + t*t*t*p[3][a]);
});
const svg = (body, pixels = 240) => `<svg xmlns="http://www.w3.org/2000/svg" width="${pixels}" height="${pixels}" viewBox="0 0 240 240">${body}</svg>`;
function puppy(t=0, boil=0, hero=false, accent=ACCENT) {
 const k=B.kit(h,{boil});
 const ear=B.EASE_OUT(B.seg(t,0,.7));
 const star=B.EASE_OUT(B.seg(t,.2,1));
 const w=3.6;
 // A tapered cheek and a smaller muzzle keep the face light at native icon sizes.
 const leftEar='M90 87 C82 77 72 78 64 87 C54 99 49 119 52 139 C50 153 55 165 63 168 C72 171 80 157 83 144 L94 106 Z';
 const rightEar='M153 84 C161 74 172 77 179 86 C188 99 193 118 190 134 C190 148 183 163 176 164 C167 166 161 152 157 138 L149 101 Z';
 const shadow=hero ? Array.from({length:5},(_,i)=>k.line([40+i*11,226],[54+i*11,232],1.7,160+i*7,.5)).join('') : '';
 const folder=hero ? h('g',{},
   k.poly([[48,167],[86,167],[98,177],[192,177],[195,216],[47,216]],'#FFFFFF',w,170),
   k.hatch(5,(i,r)=>[173+i*4,185+r*3],(i,r)=>[173+i*4,207-r*3],1.6,182),
   k.curve(bez([[70,189],[74,192],[79,195],[82,197]],9),2.6,210),
   k.curve(bez([[82,197],[78,200],[74,203],[70,206]],9),2.6,215),
   k.line([94,205],[112,205],2.6,218,.5)) : '';
 const ears=h('g',{},
   h('g',{transform:`rotate(${-12*ear} 87 96)`},h('path',{d:leftEar,fill:INK}),
      k.curve(bez([[62,111],[56,128],[57,146],[63,154]],20),1.5,21,.3).replaceAll('fill="#111"','fill="#FFFFFF"')),
   h('g',{transform:`rotate(${9*ear} 155 96)`},h('path',{d:rightEar,fill:INK}),
      k.curve(bez([[179,109],[184,125],[181,142],[176,149]],20),1.5,25,.3).replaceAll('fill="#111"','fill="#FFFFFF"')));
 const face=h('g',{},
   h('path',{d:'M88 91 C85 81 92 72 105 69 C113 64 119 69 124 67 C130 64 139 68 144 72 C155 76 161 88 162 104 C169 120 166 144 154 161 C145 176 132 181 120 179 C102 177 91 163 85 147 C78 129 80 105 88 91 Z',fill:'#FFFFFF'}),
   k.curve(bez([[88,92],[85,81],[92,72],[105,69]]),w,31,.45),
   k.curve(bez([[104,69],[113,64],[119,69],[124,67]]),w,36,.35),
   k.curve(bez([[123,67],[130,64],[139,68],[144,72]]),w,39,.35),
   k.curve(bez([[143,71],[155,76],[161,88],[162,105]]),w,42,.45),
   k.curve(bez([[162,103],[169,120],[166,144],[154,161]]),w,53,.45),
   k.curve(bez([[155,160],[145,176],[132,181],[120,179]]),w,60,.45),
   k.curve(bez([[121,179],[102,177],[91,163],[85,147]]),w,64,.45),
   k.curve(bez([[85,148],[78,129],[80,105],[88,91]]),w,75,.45),
   h('ellipse',{cx:105,cy:112,rx:5.8,ry:7.2,fill:INK}),
   h('ellipse',{cx:140,cy:111,rx:5.5,ry:6.9,fill:INK}),
   h('ellipse',{cx:103.3,cy:109.5,rx:1.7,ry:2,fill:'#FFFFFF'}),
   h('ellipse',{cx:138.5,cy:108.5,rx:1.6,ry:1.9,fill:'#FFFFFF'}),
   k.curve(bez([[98,98],[101,95],[106,95],[110,97]],14),2,86,.25),
   k.curve(bez([[133,97],[136,94],[141,95],[144,97]],14),2,97,.25),
   h('path',{d:'M117 132 C120 129 132 130 135 134 C136 138 128 143 125 143 C121 142 115 136 117 132 Z',fill:INK}),
   k.curve(bez([[125,141],[124,145],[125,147],[126,150]],12),2.2,108,.25),
   k.curve(bez([[126,149],[121,156],[112,155],[110,149]],18),2.3,119,.3),
   k.curve(bez([[126,150],[132,155],[141,151],[143,145]],18),2.3,130,.3));
 const paws=hero ? h('g',{},
   h('path',{d:'M73 183 C74 172 89 170 99 178 C105 184 102 197 94 199 L80 199 C74 198 71 190 73 183 Z',fill:'#FFFFFF'}),
   k.curve(bez([[73,185],[74,171],[91,171],[99,179]],20),w,235),
   k.curve(bez([[99,179],[106,187],[101,199],[94,199]],20),w,247),
   k.curve(bez([[94,199],[83,202],[70,198],[73,185]],20),w,259),
   k.line([82,190],[82,197],1.8,264,.3),k.line([91,190],[91,198],1.8,269,.3),
   h('path',{d:'M149 183 C151 175 163 174 171 182 C178 190 173 201 166 202 L154 200 C148 198 146 190 149 183 Z',fill:'#FFFFFF'}),
   k.curve(bez([[149,184],[151,174],[165,176],[171,182]],20),w,281),
   k.curve(bez([[171,182],[178,190],[173,202],[166,202]],20),w,293),
   k.curve(bez([[166,202],[152,203],[145,198],[149,184]],20),w,305),
   k.line([157,192],[157,198],1.8,312,.3),k.line([165,192],[165,199],1.8,319,.3)) : '';
 const sparkle=k.sparkle(190,57-10*star,7.5+2.5*star,Math.PI/2*star,accent,140);
 const ticks=hero && star>.05 ? h('g',{opacity:star.toFixed(3)},
   k.sparkle(38,75,4.5,0,'#FFFFFF',145),
   k.rays(190,57-10*star,16,5,[-70,5,65],star,2.6,149)) : '';
 return shadow+folder+ears+face+paws+sparkle+ticks;
}
const mark=svg(puppy());
const welcome=svg(puppy(0,0,true));
const app=svg(h('rect',{x:8,y:8,width:224,height:224,rx:50,fill:'#FFFFFF'})+h('g',{transform:'translate(120 120) scale(1.10) translate(-120 -120)'},puppy()));
await Promise.all([
 writeFile(path.join(asset,'fay-mark.svg'),mark),
 writeFile(path.join(asset,'fay-welcome.svg'),welcome),
 writeFile(path.join(asset,'fay-app-icon.svg'),app),
 writeFile(path.join(outputs,'fay-icon.svg'),app),
 sharp(Buffer.from(app)).resize(1024,1024).png().toFile(path.join(outputs,'fay-icon.png')),
 sharp(Buffer.from(mark)).resize(256,256).png().toFile(path.join(asset,'fay-mark.png')),
 sharp(Buffer.from(app)).resize(1024,1024).png().toFile(path.join(asset,'fay-app-icon.png')),
 sharp(Buffer.from(welcome)).resize(480,480).png().toFile(path.join(outputs,'fay-puppy.png'))
]);
// One cached GPU image covers the complete reversible hover and three brush seeds.
const frames=[];
const vectorFrames = Array.from({length:3},()=>[]);
for(let row=0;row<3;row++) for(let col=0;col<21;col++) {
 const source=svg(puppy(col/20,row,true),320);
 vectorFrames[row].push(source);
 const input=await sharp(Buffer.from(source)).png().toBuffer();
 frames.push({input,left:col*320,top:row*320});
}
await sharp({create:{width:21*320,height:3*320,channels:4,background:{r:0,g:0,b:0,alpha:0}}})
 .composite(frames).png().toFile(path.join(asset,'fay-welcome-atlas.png'));
const iconset=path.join(work,'fay.iconset');await mkdir(iconset,{recursive:true});
for(const [base,scale] of [[16,1],[16,2],[32,1],[32,2],[128,1],[128,2],[256,1],[256,2],[512,1],[512,2]]) {
 await sharp(Buffer.from(app)).resize(base*scale,base*scale).png().toFile(path.join(iconset,`icon_${base}x${base}${scale===2?'@2x':''}.png`));
}
if (!process.argv.includes('--skip-icns')) {
 execFileSync('iconutil',['-c','icns',iconset,'-o',path.join(root,'packaging/macos/fay.icns')]);
}
// Review board uses actual vector assets on light/dark surfaces and native icon sizes.
const board=`<svg xmlns="http://www.w3.org/2000/svg" width="1440" height="900" viewBox="0 0 1440 900">
<rect width="1440" height="900" fill="#FFFFFF"/><text x="70" y="100" fill="${INK}" font-family="PingFang SC, Arial, sans-serif" font-size="42" font-weight="700">Fay</text>
<text x="70" y="140" fill="${INK}" font-family="PingFang SC, Arial, sans-serif" font-size="17">陪你完成每一次任务。</text>
<g transform="translate(90 180) scale(1.6)">${puppy(0,0,true)}</g>
<g transform="translate(665 180) scale(1.6)">${puppy(1,1,true)}</g>
<text x="180" y="590" fill="${INK}" font-family="PingFang SC, Arial, sans-serif" font-size="16">静态姿态</text><text x="760" y="590" fill="${INK}" font-family="PingFang SC, Arial, sans-serif" font-size="16">悬停姿态</text>
<rect x="70" y="650" width="1290" height="190" rx="22" fill="${INK}"/>
<g transform="translate(100 666) scale(.48)">${h('rect',{x:8,y:8,width:224,height:224,rx:50,fill:'#FFFFFF'})+puppy()}</g>
${[128,64,32,16].map((size,i)=>`<g transform="translate(${310+i*210} ${674+(128-size)/2}) scale(${size/240})">${h('rect',{x:8,y:8,width:224,height:224,rx:50,fill:'#FFFFFF'})+puppy()}</g><text x="${310+i*210}" y="826" fill="#FFFFFF" font-family="PingFang SC, Arial, sans-serif" font-size="14">${size}px</text>`).join('')}
</svg>`;
await sharp(Buffer.from(board)).png().toFile(path.join(outputs,'fay-brand-board.png'));
await writeFile(path.join(outputs,'fay-puppy.svg'),welcome);
await writeFile(path.join(work,'puppy-hover.svg'),svg(puppy(1,1,true)));
const preview=`<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Fay · 小狗品牌</title>
<style>body{margin:0;background:#fff;color:#111;font:16px -apple-system,BlinkMacSystemFont,sans-serif}main{max-width:900px;margin:64px auto;padding:24px}h1{font-size:42px;letter-spacing:-1.5px;margin:0 0 16px}.stage{display:flex;align-items:center;justify-content:center;min-height:340px;border:1px solid #111;border-radius:24px;margin:32px 0}.art{width:240px;height:240px;outline:none}.art svg{width:100%;height:100%}.art:focus-visible{outline:2px solid #D8835F;outline-offset:12px;border-radius:16px}.controls{display:flex;flex-wrap:wrap;gap:24px;align-items:center}select{background:white;color:#111;border:1px solid #111;border-radius:8px;padding:8px}input{accent-color:#D8835F}.note{margin-top:28px;line-height:1.6}a{color:#111}</style>
<main><h1>Fay</h1><p>陪你完成每一次任务。</p><div class="stage"><div class="art" tabindex="0" aria-label="Fay 小狗插画，悬停或聚焦以播放动效"></div></div><div class="controls"><label>强调色 <select id="accent"><option value="#D8835F">暖橙</option><option value="#D5A346">麦黄</option><option value="#78916C">橄榄绿</option></select></label><label><input id="boil" type="checkbox" checked> 手绘线条动效</label></div><p class="note">把鼠标放到小狗上，或用 Tab 聚焦插画。移开时，插画从当前位置恢复。系统开启“减少动态效果”时，插画保持静止。</p></main>
<script id="frames" type="application/json">${JSON.stringify(vectorFrames)}</script><script>
const frames=JSON.parse(document.querySelector('#frames').textContent),art=document.querySelector('.art'),accent=document.querySelector('#accent'),boil=document.querySelector('#boil'),reduced=matchMedia('(prefers-reduced-motion:reduce)');let current=0,from=0,target=0,started=0,hovered=false,hoveredAt=0,raf=0;
function draw(now){const seed=hovered&&boil.checked&&!reduced.matches?Math.floor((now-hoveredAt)/140)%3:0;art.innerHTML=frames[seed][Math.round(current*20)].replaceAll('#D8835F',accent.value);}
function step(now){if(reduced.matches){current=0;target=0;}else{const distance=Math.min(Math.abs(target-from),(now-started)/620);current=from+Math.sign(target-from)*distance;}draw(now);raf=(current!==target||hovered&&boil.checked&&!reduced.matches)?requestAnimationFrame(step):0;}
function play(on){const now=performance.now();cancelAnimationFrame(raf);from=current;target=on&&!reduced.matches?1:0;started=now;hovered=on;hoveredAt=now;raf=requestAnimationFrame(step);}
art.addEventListener('mouseenter',()=>play(true));art.addEventListener('mouseleave',()=>play(false));art.addEventListener('focus',()=>play(true));art.addEventListener('blur',()=>play(false));accent.addEventListener('change',()=>draw(performance.now()));boil.addEventListener('change',()=>{draw(performance.now());if(hovered&&!raf)raf=requestAnimationFrame(step);});reduced.addEventListener('change',()=>play(hovered));draw(0);
</script></html>`;
await writeFile(path.join(outputs,'fay-brand-preview.html'),preview);
console.log('Generated Fay vector artwork, native hover atlas and brand review board.');
