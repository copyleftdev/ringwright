import * as THREE from 'three';
import { OBJLoader } from 'three/addons/loaders/OBJLoader.js';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

const $ = (selector) => document.querySelector(selector);
const base = import.meta.env.BASE_URL;
const models = {
  bracket: {name:'Angle bracket', title:'A little bracket.\nA lot of possibility.', features:'Rounded bend · two through-holes', color:0x83bca3, surface:'#ecf2ed', backdrop:'#d6e7dc', dimensions:'41 × 40 × 40 mm', volume:'15,617.65 mm³', zUp:true},
  flange: {name:'Flange', title:'A circle,\nwith a purpose.', features:'Raised neck · six-hole circular pattern', color:0xe99880, surface:'#f5eae4', backdrop:'#eed1c1', dimensions:'60 × 60 × 24 mm', volume:'21,130.35 mm³', zUp:true},
  heatsink: {name:'Heat sink', title:'One feature.\nEight times the possibility.', features:'Eight fins · one linear pattern', color:0xe3bd59, surface:'#f5f0df', backdrop:'#ede0b4', dimensions:'70 × 45 × 29 mm', volume:'40,600.00 mm³', zUp:true},
  funnel: {name:'Funnel', title:'A profile.\nA whole new dimension.', features:'Hollow section · 360° revolution', color:0xafa3d3, surface:'#eeebf5', backdrop:'#ddd6ed', dimensions:'60 × 55 × 60 mm', volume:'8,915.84 mm³', zUp:false},
};
const announce = (text) => { $('#announcement').textContent = text; };
let activeId = 'bracket';
let reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
let paused = reduced;
let renderMode = 'solid';
let selectScene = () => {};
let resetCamera = () => {};
let changeMode = () => {};
let updateMotion = () => {};

function setModel(id) {
  if (!models[id]) return;
  activeId = id;
  const m = models[id];
  $('.fallback').src = `${base}images/${id}-fallback.png`;
  $('.fallback').alt = `Ringwright CAD render of the ${m.name.toLowerCase()}`;
  $('#model-name').replaceChildren(...m.title.split('\n').flatMap((line,i) => i ? [document.createElement('br'),document.createTextNode(line)] : [document.createTextNode(line)]));
  $('#model-features').textContent = m.features;
  $('#dimension-label').textContent = m.dimensions;
  $('#evidence-name').textContent = m.name;
  $('#evidence-volume').textContent = m.volume;
  $('#download-step').href = `${base}downloads/${id}.step`;
  $('.hero-stage').style.background = m.surface;
  $('.stage-backdrop').style.background = m.backdrop;
  $('#viewport').setAttribute('aria-label',`Interactive 3D ${m.name.toLowerCase()}. Drag to rotate, or use the view controls below.`);
  document.querySelectorAll('[data-model]').forEach(button => {
    const selected = button.dataset.model === id;
    button.classList.toggle('active',selected);
    button.setAttribute('aria-pressed',String(selected));
  });
  selectScene(id);
  announce(`${m.name} selected. ${m.dimensions}. Solid and STEP validation passed.`);
}
document.querySelectorAll('[data-model]').forEach(button => button.addEventListener('click',() => setModel(button.dataset.model)));
document.querySelectorAll('[data-study]').forEach(button => button.addEventListener('click',() => {
  setModel(button.dataset.study);
  $('#playground').scrollIntoView({behavior:reduced?'instant':'smooth',block:'center'});
}));
document.querySelectorAll('[data-mode]').forEach(button => button.addEventListener('click',() => {
  renderMode = button.dataset.mode;
  document.querySelectorAll('[data-mode]').forEach(b => {b.classList.toggle('selected',b===button); b.setAttribute('aria-pressed',String(b===button));});
  changeMode();
  announce(`${renderMode === 'section' ? 'Clipped section preview. Cut faces are open for inspection.' : renderMode+' view'} selected.`);
}));
$('#reset-view').addEventListener('click',() => {resetCamera();announce('View reset.');});
function motionUI() {
  $('#motion-label').textContent=paused?'Play':'Pause';
  $('#motion-toggle').setAttribute('aria-label',paused?'Start automatic rotation':'Pause automatic rotation');
  $('#motion-toggle').setAttribute('aria-pressed',String(paused));
  $('#pause-icon').innerHTML=paused?'<path d="m7 4 8 6-8 6Z"/>':'<path d="M7 5v10M13 5v10"/>';
  $('#footer-motion').textContent=reduced?'Enable motion':'Reduce motion';
  document.body.classList.toggle('reduced-motion',reduced);
  document.documentElement.style.scrollBehavior=reduced?'auto':'';
  updateMotion();
}
$('#motion-toggle').addEventListener('click',() => {if(paused&&reduced)reduced=false;paused=!paused;motionUI();});
$('#footer-motion').addEventListener('click',() => {reduced=!reduced;paused=reduced;motionUI();announce(reduced?'Reduced motion enabled.':'Motion enabled.');});
matchMedia('(prefers-reduced-motion: reduce)').addEventListener('change',event => {reduced=event.matches;paused=reduced;motionUI();});
motionUI();

async function initScene() {
  const viewport = $('#viewport');
  const scene = new THREE.Scene();
  const renderer = new THREE.WebGLRenderer({antialias:true,alpha:true,powerPreference:'low-power'});
  renderer.setPixelRatio(Math.min(devicePixelRatio,1.75));
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  renderer.toneMappingExposure = 1.3;
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = THREE.PCFShadowMap;
  renderer.localClippingEnabled = true;
  renderer.domElement.tabIndex=0;
  renderer.domElement.setAttribute('aria-label','3D model. Use arrow keys to rotate, Home to reset.');
  viewport.append(renderer.domElement);
  const camera = new THREE.PerspectiveCamera(35,1,.1,100);
  camera.position.set(5,3.4,-6);
  const controls = new OrbitControls(camera,renderer.domElement);
  controls.enableDamping=true;controls.dampingFactor=.07;controls.enablePan=false;controls.enableZoom=false;controls.autoRotate=!paused;controls.autoRotateSpeed=.45;
  controls.minPolarAngle=.15;controls.maxPolarAngle=Math.PI-.15;
  controls.target.set(0,.12,0);controls.update();controls.saveState();
  resetCamera=() => {controls.reset();};
  renderer.domElement.addEventListener('keydown',event => {
    if(!['ArrowLeft','ArrowRight','ArrowUp','ArrowDown','Home'].includes(event.key))return;
    event.preventDefault();paused=true;motionUI();
    if(event.key==='Home'){controls.reset();return;}
    const offset=camera.position.clone().sub(controls.target);const spherical=new THREE.Spherical().setFromVector3(offset);
    if(event.key==='ArrowLeft')spherical.theta-=.15;
    if(event.key==='ArrowRight')spherical.theta+=.15;
    if(event.key==='ArrowUp')spherical.phi=Math.max(.15,spherical.phi-.15);
    if(event.key==='ArrowDown')spherical.phi=Math.min(Math.PI-.15,spherical.phi+.15);
    camera.position.copy(controls.target).add(new THREE.Vector3().setFromSpherical(spherical));controls.update();
  });
  controls.addEventListener('start',() => {paused=true;motionUI();});
  const environment = new RoomEnvironment();
  const pmrem = new THREE.PMREMGenerator(renderer);
  const envMap = pmrem.fromScene(environment,.04);
  scene.environment=envMap.texture;scene.environmentIntensity=.55;environment.dispose();pmrem.dispose();
  const hemi=new THREE.HemisphereLight(0xffffff,0xaab4a6,2);scene.add(hemi);
  const key=new THREE.DirectionalLight(0xfff4e9,3.2);key.position.set(-3,6,-4);key.castShadow=true;key.shadow.mapSize.set(1024,1024);key.shadow.camera.left=-5;key.shadow.camera.right=5;key.shadow.camera.top=5;key.shadow.camera.bottom=-5;key.shadow.normalBias=.035;key.shadow.bias=-.0001;scene.add(key);
  const fill=new THREE.DirectionalLight(0xe2edff,1.5);fill.position.set(4,2,3);scene.add(fill);
  const floor=new THREE.Mesh(new THREE.PlaneGeometry(200,200),new THREE.ShadowMaterial({opacity:.1}));floor.rotation.x=-Math.PI/2;floor.position.y=-1.65;floor.receiveShadow=true;scene.add(floor);
  const modelRoot=new THREE.Group();scene.add(modelRoot);
  const clippingPlane=new THREE.Plane(new THREE.Vector3(-1,0,0),.35);
  const cache=new Map();const pending=new Map();
  let shown=null;let desired=activeId;let reveal=0;let switching=false;
  const loader=new OBJLoader();
  async function loadModel(id) {
    if(cache.has(id))return cache.get(id);
    if(pending.has(id))return pending.get(id);
    const promise=loader.loadAsync(`${base}models/${id}.obj`).then(obj => {
      const m=models[id];
      if(m.zUp)obj.rotation.x=-Math.PI/2;
      obj.updateMatrixWorld(true);
      const box=new THREE.Box3().setFromObject(obj);const center=box.getCenter(new THREE.Vector3());const size=box.getSize(new THREE.Vector3());
      const scale=3.1/Math.max(size.x,size.y,size.z);
      const wrapper=new THREE.Group();wrapper.add(obj);obj.position.sub(center);wrapper.scale.setScalar(scale);
      obj.traverse(child => {
        if(!child.isMesh)return;
        child.material.dispose();
        child.material=new THREE.MeshStandardMaterial({color:m.color,metalness:.2,roughness:.32,side:THREE.DoubleSide,transparent:true,opacity:1});
        child.castShadow=true;child.receiveShadow=true;
        // OBJ flat normals preserve the exact CAD faces; crease edges come from the real mesh.
        const edges=new THREE.LineSegments(new THREE.EdgesGeometry(child.geometry,27),new THREE.LineBasicMaterial({color:0x244b3b,transparent:true,opacity:.22}));
        edges.userData.isEdge=true;child.add(edges);
      });
      cache.set(id,wrapper);return wrapper;
    }).finally(() => pending.delete(id));pending.set(id,promise);return promise;
  }
  function applyMode(){
    if(!shown)return;
    shown.traverse(child=>{
      if(!child.material)return;
      child.material.clippingPlanes=renderMode==='section'?[clippingPlane]:[];
      if(child.isMesh){child.material.opacity=renderMode==='edges'?.035:1;child.castShadow=renderMode!=='edges';child.material.depthWrite=renderMode!=='edges';}
      else if(child.userData.isEdge){child.material.opacity=renderMode==='edges'?.85:.22;}
      child.material.needsUpdate=true;
    });
  }
  changeMode=applyMode;
  function mount(id){
    if(shown)modelRoot.remove(shown);
    shown=cache.get(id);modelRoot.add(shown);reveal=reduced?1:0;modelRoot.scale.setScalar(reveal || .001);modelRoot.rotation.z=reduced?0:-.12;switching=false;applyMode();
    $('#loading').hidden=true;renderer.domElement.hidden=false;$('.fallback').hidden=true;
  }
  selectScene=async(id)=>{
    desired=id;switching=false;
    try{
      if(!cache.has(id)){ $('#loading').textContent='Preparing the geometry…';$('#loading').hidden=false;await loadModel(id); }
      if(desired!==id)return;
      if(reduced||!shown)mount(id);else switching=true;
    }catch(error){if(desired!==id)return;console.error('Unable to load model',error);renderer.domElement.hidden=true;$('.fallback').hidden=false;$('#loading').textContent='This model could not load. Choose another study or reload the page.';$('#loading').hidden=false;}
  };
  await selectScene(activeId);
  let isVisible=true;
  const clock=new THREE.Timer();clock.connect(document);
  function frame(){
    clock.update();const dt=Math.min(clock.getDelta(),.05);
    if(switching){reveal=THREE.MathUtils.damp(reveal,0,14,dt);if(reveal<.025)mount(desired);}
    else reveal=reduced?1:THREE.MathUtils.damp(reveal,1,7,dt);
    modelRoot.scale.setScalar(Math.max(.001,reveal));
    modelRoot.rotation.z=reduced?0:(1-reveal)*-.12;
    modelRoot.position.y=paused||reduced?0:Math.sin(clock.getElapsed()*1.2)*.045;
    controls.update(dt);renderer.render(scene,camera);
  }
  function loopState(){renderer.setAnimationLoop(isVisible&&!document.hidden?frame:null);}
  updateMotion=()=>{controls.autoRotate=!paused&&!reduced;loopState();};
  const observer=new IntersectionObserver(entries=>{isVisible=entries[0].isIntersecting;loopState();},{rootMargin:'100px'});observer.observe(viewport);
  document.addEventListener('visibilitychange',loopState);
  const resize=new ResizeObserver(()=>{const {width,height}=viewport.getBoundingClientRect();camera.aspect=width/height;camera.updateProjectionMatrix();renderer.setSize(width,height);});resize.observe(viewport);
  renderer.domElement.addEventListener('webglcontextlost',event=>{event.preventDefault();renderer.setAnimationLoop(null);renderer.domElement.hidden=true;$('.fallback').hidden=false;$('#loading').textContent='3D preview paused. Reload to restore it; STEP downloads remain available.';$('#loading').hidden=false;});
  loopState();
  // Load the remaining small CAD meshes after the first model is visible.
  Promise.allSettled(Object.keys(models).filter(id=>id!==activeId).map(loadModel));
  window.addEventListener('pageshow',event=>{if(event.persisted)loopState();});
  window.addEventListener('pagehide',event=>{renderer.setAnimationLoop(null);if(event.persisted)return;observer.disconnect();resize.disconnect();controls.dispose();clock.dispose();envMap.dispose();scene.traverse(node=>{node.geometry?.dispose();if(node.material)for(const m of Array.isArray(node.material)?node.material:[node.material])m.dispose();});for(const object of cache.values())if(object!==shown)object.traverse(node=>{node.geometry?.dispose();node.material?.dispose();});renderer.dispose();});
}
initScene().catch(error=>{
  console.error('3D initialization failed',error);
  $('#loading').textContent='3D preview is unavailable in this browser. The model files are ready to download.';
  $('#loading').style.cssText='inset:auto 16px 0;padding:10px;background:#fff;font-size:12px';
  $('.fallback').hidden=false;
  $('#motion-toggle').disabled=true;
  document.querySelectorAll('[data-mode],#reset-view').forEach(b=>b.disabled=true);
});

const steps=[
 {file:'bracket.json',label:'tab-sketch',note:'A named parameter, ready to change.',code:{op:'add_parameter',id:'thickness',parameter:{value:6,unit:'mm',greater_than:0}}},
 {file:'formed_blank.json',label:'tab-build',note:'A constrained profile becomes a solid.',code:{op:'add_feature',feature:{id:'formed_blank',version:1,type:'extrude',profile:{feature:'bend_profile',role:'outline',expect:1},depth:'width'}}},
 {file:'checks.json',label:'tab-check',note:'Actual result from the bracket’s dry-run.',code:{checks_passed:true,solid:{kernel_valid:true,solids:1,volume_mm3:15617.654794430015},mesh:{watertight:true,open_edges:0},sketches:{degrees_of_freedom:0}}}
];
let stepIndex=0;
function setStep(index){stepIndex=index;const step=steps[index];$('#code-filename').textContent=step.file;$('#code-content').textContent=JSON.stringify(step.code,null,2);$('#code-note').textContent=step.note;$('#process-panel').setAttribute('aria-labelledby',step.label);document.querySelectorAll('[data-step]').forEach(b=>{const selected=Number(b.dataset.step)===index;b.setAttribute('aria-selected',String(selected));b.tabIndex=selected?0:-1;});}
document.querySelectorAll('[data-step]').forEach(b=>{b.addEventListener('click',()=>setStep(Number(b.dataset.step)));b.addEventListener('keydown',event=>{if(['ArrowDown','ArrowRight','ArrowUp','ArrowLeft','Home','End'].includes(event.key)){event.preventDefault();const next=event.key==='Home'?0:event.key==='End'?2:(stepIndex+(event.key==='ArrowDown'||event.key==='ArrowRight'?1:2))%3;setStep(next);$(`[data-step="${next}"]`).focus();}});});
setStep(0);
async function copy(text,button){const original=button.textContent;try{await navigator.clipboard.writeText(text);button.textContent='Copied';announce('Copied to clipboard.');}catch{button.textContent='Select to copy';announce('Clipboard unavailable. Select the displayed text to copy it.');}setTimeout(()=>button.textContent=original,1800);}
$('#copy-code').addEventListener('click',()=>copy(JSON.stringify(steps[stepIndex].code,null,2),$('#copy-code')));
$('#copy-install').addEventListener('click',()=>copy('cargo build -p ringwright',$('#copy-install')));
