import {readFileSync,writeFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
const site=new URL('../',import.meta.url);
const sources=[['Overview','public/index.md'],['Getting started','../README.md'],['CLI and MCP usage','../docs/usage.md']];
const repo='https://github.com/copyleftdev/ringwright/blob/main/';
const sections=sources.map(([title,path])=>{
 let text=readFileSync(new URL(path,site),'utf8');
 if(path.startsWith('../')){
  const dir=path.includes('/docs/')?'docs/':'';
  text=text.replace(/\]\(([^)]+)\)/g,(match,target)=>{
   if(/^(https?:|#)/.test(target))return match;
   return `](${new URL(dir+target,repo).href})`;
  });
 }
 return `## ${title}\n\n${text}`;
});
writeFileSync(new URL('public/llms-full.txt',site),'# Ringwright — complete text guide\n\nGenerated from the public project documentation.\n\n'+sections.join('\n\n---\n\n'));
console.log('Generated public/llms-full.txt from project documentation.');
