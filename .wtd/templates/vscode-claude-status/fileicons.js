// The icon beside a file's name in the Changes panel, by extension (or by name: Dockerfile, .gitignore).
// The page runs this too: changespanel.js puts makeFileIcon's source into changes.html, so it has to stand alone.
function makeFileIcon() {
  const svg=(inner)=>'<svg viewBox="0 0 16 16" width="15" height="15">'+inner+'</svg>';
  const cyl=(c)=>svg('<g><ellipse cx="8" cy="4" rx="5" ry="2" fill="'+c+'"/><path d="M3 4v8c0 1.1 2.24 2 5 2s5-.9 5-2V4c0 1.1-2.24 2-5 2S3 5.1 3 4z" fill="'+c+'" opacity=".92"/><ellipse cx="8" cy="4" rx="5" ry="2" fill="#fff" opacity=".2"/><path d="M3 8c0 1.1 2.24 2 5 2s5-.9 5-2M3 11c0 1.1 2.24 2 5 2s5-.9 5-2" stroke="#fff" stroke-width=".7" fill="none" opacity=".35"/></g>');
  const goMark=(c)=>'<svg viewBox="0 0 48 30" width="24" height="15">'
    +'<g fill="'+c+'"><rect x="0" y="10" width="11" height="2.2" rx="1.1"/><rect x="2.5" y="14" width="9.5" height="2.2" rx="1.1"/><rect x="0" y="18" width="8" height="2.2" rx="1.1"/></g>'
    +'<text x="14" y="21.5" font-family="Arial,Helvetica,sans-serif" font-weight="900" font-size="18" letter-spacing="-0.5" fill="'+c+'">GO</text>'
    +'</svg>';
  const golo=goMark('#00acd7'), gomod=goMark('#cfd3d6');
  const sqbadge=(bg,txt,fg)=>svg('<rect x="1" y="1" width="14" height="14" rx="2" fill="'+bg+'"/><text x="13.5" y="12.9" font-size="7.3" font-family="Segoe UI,system-ui,sans-serif" font-weight="700" text-anchor="end" fill="'+fg+'">'+txt+'</text>');
  const tsico=sqbadge('#3178c6','TS','#fff'), jsico=sqbadge('#f7df1e','JS','#111');
  const shield=(a,b,n)=>svg('<path fill="'+a+'" d="M2.85 2 3.76 12.86 8 14.2 12.24 12.86 13.15 2Z"/><path fill="'+b+'" d="M8 3.15v9.95l3.42-1.07.74-8.88z"/><text x="8" y="10" font-size="4.7" font-family="Segoe UI,system-ui,sans-serif" font-weight="700" text-anchor="middle" fill="#fff">'+n+'</text>');
  const htmlico=shield('#e44d26','#f16529','5'), cssico=shield('#1572b6','#33a9dc','3');
  const pyico=svg('<path fill="#3776ab" d="M7.9 1.5c-3 0-2.8 1.32-2.8 1.32v1.37h2.86v.4H4.28s-1.92-.22-1.92 2.82.84 2.9.84 2.9h1.06V8.92s-.06-1.92 1.9-1.92h2.84s1.82.03 1.82-1.76V3.32S9.12 1.5 7.9 1.5zM6.32 2.4a.52.52 0 1 1 0 1.04.52.52 0 0 1 0-1.04z"/><path fill="#ffd43b" d="M8.1 14.5c3 0 2.8-1.32 2.8-1.32v-1.37H8.04v-.4h3.68s1.92.22 1.92-2.82-.84-2.9-.84-2.9h-1.06V7.08s.06 1.92-1.9 1.92H6.99s-1.82-.03-1.82 1.76v2.92S6.88 14.5 8.1 14.5zM9.68 13.6a.52.52 0 1 1 0-1.04.52.52 0 0 1 0 1.04z"/>');
  const yamlico=svg('<path d="M3.7 1.4H8.7L11.8 4.5V14.6H3.7Z" fill="#fff" stroke="#333" stroke-width=".8" stroke-linejoin="round"/>'
    +'<path d="M8.7 1.4 11.8 4.5H9.3A.6.6 0 0 1 8.7 3.9Z" fill="#d9d9d9" stroke="#333" stroke-width=".8" stroke-linejoin="round"/>'
    +'<rect x="2" y="5.2" width="9.7" height="4.1" rx=".9" fill="#f5871f"/>'
    +'<text x="6.85" y="8.25" font-size="2.85" font-family="Segoe UI,system-ui,sans-serif" font-weight="700" text-anchor="middle" letter-spacing="-.15" fill="#fff">YAML</text>'
    +'<g stroke="#b9a7e0" stroke-width=".85" stroke-linecap="round"><path d="M4.7 11.2h3.3"/><path d="M4.7 12.8h5.2"/></g>');
  const dockerico=svg('<g fill="#2496ed"><rect x="4.1" y="6.2" width="1.7" height="1.5" rx=".15"/><rect x="6.1" y="6.2" width="1.7" height="1.5" rx=".15"/><rect x="8.1" y="6.2" width="1.7" height="1.5" rx=".15"/><rect x="6.1" y="4.5" width="1.7" height="1.5" rx=".15"/><rect x="8.1" y="4.5" width="1.7" height="1.5" rx=".15"/><rect x="8.1" y="2.8" width="1.7" height="1.5" rx=".15"/><path d="M2.2 8.3h11.3c.18 0 .3.12.3.3 0 2.2-1.5 3.9-4.1 3.9H6.4C3.9 12.5 2.2 10.7 2.2 8.3z"/><path d="M13.5 7.7c.5-.55 1.45-.6 2-.25-.15.65-.85.95-1.5.95z"/></g>');
  const shico=svg('<rect x="1.5" y="2.5" width="13" height="11" rx="2" fill="#3a3d41"/><path d="M4.4 6l2.2 2-2.2 2M8 10.2h3.3" stroke="#4eaa25" stroke-width="1.2" fill="none" stroke-linecap="round" stroke-linejoin="round"/>');
  const formsico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#c74634"/><g stroke="#fff" stroke-width="1.1" stroke-linecap="round"><path d="M4.5 5.3h7M4.5 8h7M4.5 10.7h4.2"/></g>');
  const reportsico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#c74634"/><g fill="#fff"><rect x="4" y="8" width="1.7" height="3.6" rx=".2"/><rect x="7.15" y="5.8" width="1.7" height="5.8" rx=".2"/><rect x="10.3" y="4.2" width="1.7" height="7.4" rx=".2"/></g>');
  const templico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#0f9d8c"/><text x="8" y="10.7" font-size="6.6" font-family="monospace" font-weight="700" text-anchor="middle" fill="#fff">{ }</text>');
  const xmlico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#e37933"/><text x="8" y="10.4" font-size="5" font-family="monospace" font-weight="700" text-anchor="middle" fill="#fff">&lt;/&gt;</text>');
  const csvico=svg('<rect x="1.5" y="2.5" width="13" height="11" rx="1.5" fill="#1d7a4d"/><g stroke="#fff" stroke-width=".8" opacity=".9"><path d="M1.5 6.2h13M1.5 9.9h13M5.7 2.5v11M9.9 2.5v11"/></g>');
  const javaico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#e76f00"/><text x="8" y="11.3" font-size="9" font-family="Segoe UI,system-ui,sans-serif" font-weight="700" text-anchor="middle" fill="#fff">J</text>');
  const fontico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#5b4a99"/><text x="8" y="11.2" font-size="9.5" font-family="Georgia,Times,serif" font-weight="700" text-anchor="middle" fill="#fff">F</text>');
  const cogico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#4b5563"/><g stroke="#cbd5e1" stroke-width="1.1" stroke-linecap="round"><path d="M3.8 5.3h8.4M3.8 8h8.4M3.8 10.7h8.4"/></g><g fill="#e5edf5" stroke="#4b5563" stroke-width=".6"><circle cx="6.2" cy="5.3" r="1.5"/><circle cx="10" cy="8" r="1.5"/><circle cx="7" cy="10.7" r="1.5"/></g>');
  const gitico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#f05133"/><g fill="#fff"><circle cx="5.2" cy="5.2" r="1.35"/><circle cx="5.2" cy="10.8" r="1.35"/><circle cx="10.8" cy="7.6" r="1.35"/></g><g stroke="#fff" stroke-width="1.1" fill="none" stroke-linecap="round"><path d="M5.2 6.5v3"/><path d="M6.2 6 9.8 7.2"/></g>');
  const npmico=svg('<rect x="1.5" y="4.3" width="13" height="7.4" fill="#cb3837"/><path d="M3.3 5.9h9.4v4.6h-2.3V7.4H9.1v3.1H3.3z" fill="#fff"/>');
  const lockico=svg('<rect x="4" y="7.3" width="8" height="6.2" rx="1.2" fill="#e0a72e"/><path d="M5.7 7.3V5.6a2.3 2.3 0 0 1 4.6 0v1.7" fill="none" stroke="#e0a72e" stroke-width="1.5"/><circle cx="8" cy="10" r=".95" fill="#5c4410"/><rect x="7.5" y="10.6" width="1" height="1.8" rx=".5" fill="#5c4410"/>');
  const binico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#555b66"/><text x="8" y="10.5" font-size="5.6" font-family="monospace" font-weight="700" text-anchor="middle" fill="#a7f0bf">10</text>');
  const archico=svg('<rect x="2.5" y="1.8" width="11" height="12.4" rx="1.5" fill="#caa64b"/><rect x="7.2" y="1.8" width="1.6" height="12.4" fill="#93752f"/><g fill="#f4e7bc"><rect x="7.2" y="4" width="1.6" height="1.3"/><rect x="7.2" y="6.6" width="1.6" height="1.3"/><rect x="7.2" y="9.2" width="1.6" height="1.3"/></g>');
  const imgico=svg('<rect x="1.5" y="2.5" width="13" height="11" rx="1.8" fill="#2f6db0"/><circle cx="5.3" cy="6" r="1.4" fill="#ffd23f"/><path d="M2.2 13 6 8.4l2.6 3 2-2.3 3.2 3.9z" fill="#79c56a"/>');
  const pdfico=svg('<path d="M3.7 1.4H8.7L11.8 4.5V14.6H3.7Z" fill="#fff" stroke="#b23b32" stroke-width=".8" stroke-linejoin="round"/><path d="M8.7 1.4 11.8 4.5H9.3A.6.6 0 0 1 8.7 3.9Z" fill="#f2c9c4" stroke="#b23b32" stroke-width=".8" stroke-linejoin="round"/><rect x="2.2" y="8.6" width="9.1" height="3.5" rx=".7" fill="#e2372a"/><text x="6.75" y="11.2" font-size="2.9" font-family="Segoe UI,system-ui,sans-serif" font-weight="700" text-anchor="middle" letter-spacing="-.1" fill="#fff">PDF</text>');
  const txtico=svg('<path d="M3.7 1.4H8.7L11.8 4.5V14.6H3.7Z" fill="#eceff4" stroke="#868b94" stroke-width=".7" stroke-linejoin="round"/><path d="M8.7 1.4 11.8 4.5H9.3A.6.6 0 0 1 8.7 3.9Z" fill="#d4d8e0" stroke="#868b94" stroke-width=".7" stroke-linejoin="round"/><g stroke="#868b94" stroke-width=".8" stroke-linecap="round"><path d="M5 7h5M5 9h5M5 11h3"/></g>');
  const jsonico=svg('<rect x="1.5" y="1.5" width="13" height="13" rx="2.5" fill="#33373f"/><g fill="none" stroke="#e6b74b" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><path d="M6.4 3.6C4.9 3.6 5 4.6 5 6c0 1.3-1 2-1 2s1 .7 1 2c0 1.4-.1 2.4 1.4 2.4"/><path d="M9.6 3.6c1.5 0 1.4 1 1.4 2.4 0 1.3 1 2 1 2s-1 .7-1 2c0 1.4.1 2.4-1.4 2.4"/></g>');
  const proto='<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke-width="3.4" stroke-linecap="round" stroke-linejoin="round">'
    +'<path d="M10 4 3.6 12" stroke="#ea4335"/><path d="M3.6 12 10 20" stroke="#4285f4"/>'
    +'<path d="M14 4 20.4 12" stroke="#34a853"/><path d="M20.4 12 14 20" stroke="#fbbc05"/>'
    +'</svg>';
  const mdlogo='<svg viewBox="0 0 208 128" width="24" height="15">'
    +'<rect x="4" y="4" width="200" height="120" rx="14" fill="none" stroke="#519aba" stroke-width="9"/>'
    +'<path fill="#519aba" d="M30 98V30h20l20 25 20-25h20v68H90V59L70 84 50 59v39z"/>'
    +'<path fill="#519aba" d="M155 98 125 65h20V30h20v35h20z"/>'
    +'</svg>';
  const by = new Map();
  const set = (icon, exts) => exts.split(' ').forEach((e) => by.set(e, icon));
  set(golo, 'go');
  set(gomod, 'mod sum work');
  set(cyl('#dd6b9a'), 'sql');
  set(cyl('#336791'), 'pgsql psql ddl');
  set(proto, 'proto protoset');
  set(tsico, 'ts tsx mts cts');
  set(jsico, 'js mjs cjs jsx');
  set(jsonico, 'json jsonc json5 map');
  set(mdlogo, 'md markdown mdx');
  set(yamlico, 'yaml yml');
  set(shico, 'sh bash zsh fish ps1 bat cmd mk makefile');
  set(htmlico, 'html htm');
  set(cssico, 'css scss sass less');
  set(pyico, 'py pyi pyw');
  set(binico, 'pyc exe dll so wasm bin o a dylib obj');
  set(dockerico, 'dockerfile dockerignore');
  set(xmlico, 'xml xsd xsl xslt plist');
  set(csvico, 'csv tsv xls xlsx');
  set(javaico, 'java jar class kt');
  set(formsico, 'fmb pll olb mmb mez pld fmx plx');
  set(reportsico, 'rdf rep rdfx');
  set(templico, 'tmpl tpl templ template hbs gotmpl gohtml mustache ejs');
  set(imgico, 'png jpg jpeg gif bmp ico svg icns webp tiff tif avif');
  set(pdfico, 'pdf');
  set(fontico, 'ttf otf woff woff2 eot');
  set(archico, 'zip tar gz tgz 7z rar xz bz2 zst');
  set(lockico, 'lock pem crt cert cer key pub p12 pfx jks keystore p2s');
  set(npmico, 'npmignore npmrc');
  set(gitico, 'gitignore gitattributes gitkeep gitmodules git mailmap');
  set(cogico, 'env ini toml cfg conf config properties ora editorconfig eslintrc eslintignore prettierrc prettierignore hintrc firebaserc babelrc sqlfluff sqlfluffignore fingerprintignore service example development production local dbc');
  set(txtico, 'txt log list golden dat out text license licence copying notice authors changelog response');
  const other = svg('<path fill="#9aa0a6" opacity=".9" d="M9.5 1H4a1 1 0 0 0-1 1v12a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1V4.5z"/><path fill="#fff" opacity=".3" d="M9.5 1 13 4.5H9.5z"/>');
  return (name) => by.get(String(name).split('.').pop().toLowerCase()) || other;
}

module.exports = { makeFileIcon };
