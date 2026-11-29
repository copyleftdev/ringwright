import assert from 'node:assert/strict';
import {readFileSync,existsSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {parseHTML} from 'linkedom';
const root=new URL('../',import.meta.url), base='https://copyleftdev.github.io/ringwright/';
const read=path=>readFileSync(new URL(path,root),'utf8');
const titles=new Set();
for(const [file,path] of [['index.html',''],['credits.html','credits.html']]){
 const {document}=parseHTML(read(file));
 const meta=key=>document.querySelector(`meta[property="${key}"],meta[name="${key}"]`)?.getAttribute('content');
 const canonical=document.querySelector('link[rel="canonical"]')?.getAttribute('href');
 assert.equal(canonical,base+path);assert.equal(meta('og:url'),canonical);
 assert.equal(document.querySelectorAll('h1').length,1);
 const title=document.querySelector('title').textContent;assert(!titles.has(title));titles.add(title);
 assert(meta('description').length>70 && meta('description').length<190);
 assert.equal(meta('twitter:card'),'summary_large_image');
 assert.equal(meta('og:image'),base+'social/ringwright-og.png');
 assert.equal(meta('twitter:image'),meta('og:image'));assert(meta('og:image:alt'));
 assert.equal(meta('og:image:width'),'1200');assert.equal(meta('og:image:height'),'630');
 assert(!meta('robots').includes('noindex'));
 const graph=JSON.parse(document.querySelector('script[type="application/ld+json"]').textContent);
 assert.equal(graph['@context'],'https://schema.org');assert(graph['@graph'].some(x=>x['@type']==='SoftwareSourceCode'));
 for(const node of graph['@graph'])assert(!('aggregateRating' in node));
 for(const el of document.querySelectorAll('link[href],meta[property="og:image"],meta[name="twitter:image"]')){
  const url=el.getAttribute('href')||el.getAttribute('content');
  if(!url.startsWith(base))continue;
  const path=url.slice(base.length)||'index.html';
  assert(existsSync(new URL(path,root))||existsSync(new URL('public/'+path,root)),`Missing published target: ${url}`);
 }
}
const png=readFileSync(new URL('public/social/ringwright-og.png',root));
assert.equal(png.subarray(1,4).toString(),'PNG');assert.equal(png.readUInt32BE(16),1200);assert.equal(png.readUInt32BE(20),630);
const sitemap=read('public/sitemap.xml');
assert.deepEqual([...sitemap.matchAll(/<loc>(.*?)<\/loc>/g)].map(x=>x[1]),[base,base+'credits.html']);
assert.equal(read('public/llm.txt'),read('public/llms.txt'));
for(const file of ['llms.txt','llms-full.txt','index.md']){
 const text=read('public/'+file);assert(text.startsWith('# Ringwright'));
 assert(!/\/home\/|ringwright-private|\.release\//.test(text));
 for(const [,url] of text.matchAll(/\]\((https:\/\/[^)]+)\)/g)){
  if(url.startsWith(base)){
   const path=url.slice(base.length).split('#')[0]||'index.html';
   assert(existsSync(new URL(path,root))||existsSync(new URL('public/'+path,root)),`Missing guide target ${url}`);
  }
 }
}
console.log('Passed: canonicals, social cards, PNG dimensions, structured data, sitemap, and public AI guide links.');
