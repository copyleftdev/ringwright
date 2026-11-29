import assert from 'node:assert/strict';
import {readFileSync,existsSync} from 'node:fs';
import {resolve,dirname} from 'node:path';
import {fileURLToPath} from 'node:url';
import vm from 'node:vm';
import {parseHTML} from 'linkedom';
import {OBJLoader} from 'three/addons/loaders/OBJLoader.js';
import * as THREE from 'three';
const root=resolve(dirname(fileURLToPath(import.meta.url)),'..');
const html=readFileSync(resolve(root,'index.html'),'utf8');
const {window,document}=parseHTML(html);
const source=readFileSync(resolve(root,'src/main.js'),'utf8').replace(/^import .*;\n/gm,'').replace('import.meta.env.BASE_URL',JSON.stringify('./'));
const announcements=[];
window.matchMedia=()=>({matches:false,addEventListener(){}});
const context={window,document,matchMedia:window.matchMedia,THREE,devicePixelRatio:1,console:{error(){}},navigator:{clipboard:{async writeText(s){announcements.push(s)}}},setTimeout(fn){fn();},performance};
vm.runInNewContext(source,context);
await new Promise(r=>setImmediate(r));
assert.equal(document.querySelector('#viewport').getAttribute('role'),'group');
assert.equal(document.querySelector('.fallback').hidden,false,'WebGL failure exposes image fallback');
for(const id of ['bracket','flange','heatsink','funnel']){
 document.querySelector(`[data-model="${id}"]`).click();
 assert.equal(document.querySelector('#download-step').getAttribute('href'),`./downloads/${id}.step`);
 assert.equal(document.querySelector('.fallback').getAttribute('src'),`./images/${id}-fallback.png`);
 assert.equal(document.querySelector(`[data-model="${id}"]`).getAttribute('aria-pressed'),'true');
 const obj=new OBJLoader().parse(readFileSync(resolve(root,`public/models/${id}.obj`),'utf8'));
 const bounds=new THREE.Box3().setFromObject(obj);assert(!bounds.isEmpty());
 const evidence=JSON.parse(readFileSync(resolve(root,'public/models/evidence.json'))).find(m=>m.id===id);
 let triangles=0;obj.traverse(o=>{if(o.isMesh)triangles+=o.geometry.attributes.position.count/3;});
 assert.equal(triangles,evidence.triangles);assert(evidence.valid && evidence.export_valid);
 assert(existsSync(resolve(root,`public/downloads/${id}.step`)));
 assert(existsSync(resolve(root,`public/images/${id}-fallback.png`)));
}
document.querySelector('#footer-motion').click();assert.equal(document.documentElement.style.scrollBehavior,'auto');
for(let i=0;i<3;i++){
 document.querySelector(`[data-step="${i}"]`).click();
 assert.equal(document.querySelector(`[data-step="${i}"]`).getAttribute('aria-selected'),'true');
 assert.doesNotThrow(()=>JSON.parse(document.querySelector('#code-content').textContent));
}
document.querySelector('#copy-install').click();await new Promise(r=>setImmediate(r));assert.equal(announcements.at(-1),'cargo build -p ringwright');
for(const file of ['index.html','credits.html']){
 const {document:doc}=parseHTML(readFileSync(resolve(root,file),'utf8'));
 for(const element of doc.querySelectorAll('[href],[src]')){
  const path=element.getAttribute('href')||element.getAttribute('src');
  if(path.startsWith('http')||path==='./'||path==='#')continue;
  if(path.startsWith('#')){assert(doc.getElementById(path.slice(1)),`Missing anchor ${path}`);continue;}
  const p=path.replace(/^\.\//,'');assert(existsSync(resolve(root,p))||existsSync(resolve(root,'public',p)),`Missing asset ${file}: ${path}`);
 }
}
console.log('Passed: four real meshes and evidence, fallback selections, STEP links, reduced motion, JSON tabs, clipboard, and local assets.');
