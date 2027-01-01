// A made-up Seek behind the real page: `R` answers a search, `go` says how to get to each case.
(()=>{
const row=(kind,path,title,sub='',extra={})=>({kind,path,title,sub,group:'',score:0,icon:'',data:null,...extra});
const S=new URLSearchParams(location.search), CASE=S.get('c');
const who={tool:'Claude Code',provider:'',model:'claude-opus-5-6',options:[],name:'Opus 5.6',icon:'https://claude.ai'};
const crew=[who,{...who,model:'claude-sonnet-5-6',name:'Sonnet 5.6'},{tool:'Codex',provider:'',model:'',options:[],name:'Codex',icon:'https://chatgpt.com/codex'},{tool:'OpenCode',provider:'',model:'deepseek-v4.1',options:[],name:'deepseek-v4.1',icon:'https://opencode.ai'}];
const desk={who,crew,dirs:['C:\\Users\\me\\Projects\\seek','C:\\Users\\me\\Projects\\shop'],full:false};
const chat=(id,t,s,g='Chats',live=null)=>row('chat','Claude Code:'+id,t,s,{group:g,icon:id%2?'https://chatgpt.com/codex':'https://claude.ai',data:{live}});
const chats=[chat(1,'Fix the login redirect loop','Edit auth.ts','Working now',true),chat(2,'Make the header sticky on mobile','Claude Code · shop · 5 min ago'),chat(3,'Why is the build so slow on CI','Codex · seek · 2 h ago'),chat(4,'Write tests for the parser','Claude Code · seek · yesterday'),chat(5,'Rename the config file','Codex · shop · 3 days ago'),chat(6,'Look into memory use','Claude Code · seek · 4 days ago')];
const L=(n,c)=>({name:n,color:c});
const iss=(n,t,g,d={})=>row('issue','https://github.com/acme/shop/issues/'+n,t,'acme/shop #'+n+' · sam · 2 h ago',{group:g,data:{state:'open',pr:false,labels:[],comments:0,...d}});
const issues=[iss(12,'Crash when the cart is empty and the coupon is applied twice','Waiting for your review',{pr:true,labels:[L('bug','d73a4a'),L('needs review','fbca04')],comments:4}),iss(9,'Dark mode for the settings window','Assigned to you',{labels:[L('enhancement','a2eeef')],comments:12}),iss(8,'Spanish translation','In your projects',{state:'draft',pr:true}),row('repo','/github acme/shop ','acme/shop','5 open · The shop',{group:'Repositories'})];
const conv=(p,to,st='',pr=0)=>({convert:{path:p,name:p.split('\\').pop(),from:p.split('.').pop(),to,size:345678,state:st,progress:pr,secs:st==='run'?14:0,more:st==='done'?'report.docx':st==='fail'?'It took too long':''}});
const pdf='C:\\Users\\me\\Downloads\\report.pdf';
const ask=q=>row('ask',desk.dirs[0],'Ask Opus 5.6',q?'Enter sends it, Shift+Enter starts a new line':'Type what it should do',{icon:'https://claude.ai',data:{desk,text:q}});
const targets=[['docx','Word','Keeps the layout, with Word'],['jpg','JPG','Every page as an image, in a folder'],['png','PNG','Every page as an image, in a folder'],['txt','Text','Only the text'],['md','Markdown','Text, headings and tables, without the exact layout'],['html','Web page','Text, headings and tables, without the exact layout']];
window.R=q=>{const t=q.trim();
 if(window.MOCK){const m=MOCK(q,{row,who,crew,desk,chats,issues,ask,conv,pdf});if(m)return m;}
 if(t==='/ai')return [ask(''),...chats];
 if(t.startsWith('/ai '))return [ask(t.slice(4)),row('hint','/chats '+t.slice(4),'Search your chats for this instead','/chats')];if(t.startsWith('/chats '))return [chat(7,'Make the header sticky','… «fix» the header when it …'),chat(8,'Fix the login page','Claude Code · shop · 3 days ago')];
 if(t==='/github')return issues;
 if(t==='/convert')return CASE==='convrun'?[row('source',pdf,'report.pdf','C:\\Users\\me\\Downloads',{group:'Converting',data:conv(pdf,'docx','run',0)}),row('source','C:\\b.pdf','notes.pdf','C:\\Users\\me\\Downloads',{group:'Newest files',data:conv('C:\\b.pdf','')})]:['report.pdf','photo.heic','song.wav','table.xlsx'].map(n=>row('source','C:\\Users\\me\\Downloads\\'+n,n,'C:\\Users\\me\\Downloads',{group:'Newest files',data:conv('C:\\Users\\me\\Downloads\\'+n,'')}));
 if(t.startsWith('/convert C:')){ const o=targets.map(([to,l,s])=>row('convert',to+'|'+pdf,l,s,{group:'Convert to',data:conv(pdf,to)}));
  if(CASE==='convone')return [row('stop',pdf,'Stop','You can close the bar: Seek tells you when it\'s ready',{data:conv(pdf,'docx','run')})];
  if(CASE==='convfail')return [row('convert','docx|'+pdf,'Try Word again','It took too long',{group:"It couldn't be converted",data:conv(pdf,'docx','fail')}),...o.slice(1)];
  if(CASE==='convdone')return [row('file','C:\\Users\\me\\Downloads\\report.docx','report.docx','C:\\Users\\me\\Downloads',{group:'Ready',data:conv(pdf,'docx','done')}),...o]; return o;}
 return [];};
const P={chat:{path:'x',title:'Fix the login redirect loop',sub:'Claude Code · Opus 5.6 · shop',icon:'https://claude.ai',state:'done',since:0,mine:false,about:false,desk,entries:[{k:'you',text:'after logging in it goes back to the login page, fix it'},{k:'step',text:'Read src/auth.ts'},{k:'step',text:'Search "redirect"'},{k:'step',text:'Edit src/auth.ts'},{k:'step',text:'Run npm test'},{k:'ai',text:'x',html:'<p>Fixed. The session cookie was set <strong>after</strong> the redirect, so the next page never saw it.</p><ul><li><code>src/auth.ts</code>: sets the cookie first</li><li>All 42 tests pass</li></ul><pre><code>res.cookie("sid", id);\nres.redirect("/");</code></pre>'}]},
 issue:{path:'x',issue:true,pr:false,title:'Crash when the cart is empty and the coupon is applied twice',sub:'acme/shop #12',state:'open',labels:[L('bug','d73a4a')],found:true,desk,entries:[{k:'said',who:'sam',when:'2 h ago',html:'<p>Steps:</p><ol><li>Empty the cart</li><li>Apply SAVE10 twice</li></ol><p>It crashes.</p>'},{k:'said',who:'kim',when:'1 h ago',html:'<p>Same here on Windows 11.</p>'}]}};
window.__real=async(c,a)=>{if(c==='search'){if(CASE==='wait'&&a.q.startsWith('/g'))await z(9e5);return window.R(a.q);}if(c==='info')return{os:'windows',icons:false,glass:false,ai:true,agents:true,converts:['pdf']};if(c==='page')return a.path.startsWith('https')?P.issue:CASE==='work'?{...P.chat,state:'work',since:Math.floor(Date.now()/1000)-75,mine:true,entries:P.chat.entries.slice(0,4)}:P.chat;if(c==='lang_get')return{code:window.LANG_DICT?'es':'en',dict:window.LANG_DICT};if(c==='look_get')throw 0;return null;};
window.__TAURI__={core:{invoke:(...a)=>(window.__wrap||window.__real)(...a)},event:{listen:async()=>{}},webview:{getCurrentWebview:()=>({onDragDropEvent(){}})}};
const key=(k,o={})=>document.dispatchEvent(new KeyboardEvent('keydown',{key:k,bubbles:true,cancelable:true,...o}));
const type=q=>{input.value=q;input.dispatchEvent(new Event('input'));};
const z=ms=>new Promise(r=>setTimeout(r,ms));
addEventListener('unhandledrejection',e=>{const d=document.createElement('pre');d.style.cssText='position:fixed;bottom:0;color:red;z-index:9';d.textContent=e.reason?.stack||e.reason;document.body.append(d);});
addEventListener('load',async()=>{document.body.style.background='#3a3f4a';await z(300);window.open2=1;
 const go={ai:['/ai '],aitext:['/ai fix the header'],ailong:['/ai the login page sends people back to itself after they sign in, find out why and fix it\n\nError: too many redirects\n  at auth.ts:42'],wait:['/github '],armed:['/github ',()=>key('Enter'),()=>key('Enter')],pill:['/ai ',()=>document.querySelector('.pill').click()],chats:['/chats fix'],aimenu:['/ai ',()=>key('k',{ctrlKey:true})],chat:['/ai ',()=>key('ArrowDown'),()=>key('Enter')],work:['/ai ',()=>key('ArrowDown'),()=>key('Enter')],chatmenu:['/ai ',()=>key('ArrowDown'),()=>key('Enter'),()=>key('k',{ctrlKey:true})],gh:['/github '],issue:['/github ',()=>key('Enter')],issuemenu:['/github ',()=>key('Enter'),()=>key('k',{ctrlKey:true})],conv:['/convert '],convrun:['/convert '],convone:['/convert '+pdf+' '],convdone:['/convert '+pdf+' '],convfail:['/convert '+pdf+' '],convpick:['/convert '+pdf+' '],...(window.CASES||{})}[CASE]||[];
 for(const s of go){typeof s==='string'?type(s):await s();await z(350);}});

})();