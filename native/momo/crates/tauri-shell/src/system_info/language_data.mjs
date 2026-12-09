// Writes language_data.txt: what Node's ICU (CLDR) tells `replyLanguageTag` (src/shared/reply-language.ts) about
// language tags, so `system_info.rs` answers `deviceLanguage` as main did. Run with Node (the pinned major):
//   node native/momo/crates/tauri-shell/src/system_info/language_data.mjs > native/momo/crates/tauri-shell/src/system_info/language_data.txt
// Sections: languages with an English name; 2-3 letter aliases onto them (`from=lang[-Script][-REGION]`); the usual
// script of each named language that is not Latn (`-`: none); the region that changes it (`lang-REGION=Script`); and
// the scripts with an English name.
const N = new Intl.DisplayNames(["en"], { type: "language", fallback: "none" });
const safe=(f)=>{try{return f()}catch{return undefined}};
const A="abcdefghijklmnopqrstuvwxyz";
const codes=[];
for (const a of A) for (const b of A) codes.push(a+b);
for (const a of A) for (const b of A) for (const c of A) codes.push(a+b+c);
const named=new Set();
for (const c of codes){ const l=safe(()=>new Intl.Locale(c)); if(l && l.language===c && l.language!=="und" && safe(()=>N.of(c))) named.add(c); }
const alias=[];
for (const c of codes){ const l=safe(()=>new Intl.Locale(c)); if(!l||l.language===c) continue; if(named.has(l.language)) alias.push(`${c}=${l.toString()}`); }
const usual=[];
for (const c of named){ const s=new Intl.Locale(c).maximize().script; if(s!=="Latn") usual.push(`${c}=${s??"-"}`); }
const regions=[];
for (const a of A) for (const b of A){ const r=(a+b).toUpperCase(); if(safe(()=>new Intl.Locale("und-"+r))) regions.push(r); }
for (let i=0;i<1000;i++){ const r=String(i).padStart(3,"0"); if(safe(()=>new Intl.Locale("und-"+r))) regions.push(r); }
const region=[];
for (const c of named){ const u=new Intl.Locale(c).maximize().script; for(const r of regions){ const s=safe(()=>new Intl.Locale(c+"-"+r).maximize().script); if(s!==u) region.push(`${c}-${r}=${s??"-"}`);} }
const scripts=[];
for (const a of A.toUpperCase()) for (const b of A) for (const c of A) for (const d of A){ const s=a+b+c+d; if(safe(()=>N.of("en-"+s))) scripts.push(s);}
// verify lang-script naming composes
const wrap=(xs)=>{const out=[];let line="";for(const x of xs){if(line.length+x.length+1>118){out.push(line);line="";}line+=(line?" ":"")+x;}if(line)out.push(line);return out.join("\n");};
process.stdout.write(`# named\n${wrap([...named])}\n# alias\n${wrap(alias)}\n# usual\n${wrap(usual)}\n# region\n${wrap(region)}\n# scripts\n${wrap(scripts)}\n`);
