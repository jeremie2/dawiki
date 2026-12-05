const vm = require("node:vm");
const fs = require("node:fs");
const assert = require("node:assert/strict");
const path = require("node:path");
const code = fs.readFileSync(path.join(__dirname, "../static/js/edit_lock.js"), "utf8");
function harness(mode = "edit") {
    let now = 1000000;
    const requests = [];
    const intervals = [];
    const classes = new Map();
    const elements = new Map();
    function element(id) {
        const handlers = {};
        return { id, value: "", handlers, disabled: false, readOnly: true, hidden: false,
            parentElement: { classList: { toggle: (c,v) => classes.set(c,v) } },
            addEventListener: (name, fn) => handlers[name] = fn, textContent: "" };
    }
    for (const id of ["page-editor-form","edit-lock-status","edit-lock-countdown","btn-edit-lock-retry","btn-save","btn-cancel","markdown-input","revision-comment"])
        elements.set(id,element(id));
    const form=elements.get("page-editor-form");
    const btns=[element("bold")];
    form.querySelectorAll=()=>btns;
    form.dataset={mode,pageId:"1",baseRevision:"7",csrf:"csrf"};
    const document={getElementById: id=>elements.get(id), visibilityState:"visible",addEventListener(){}};
    const ctx=vm.createContext({document,window:{addEventListener(){}},Date:{now:()=>now},performance:{now:()=>now},
        AbortController,fetch:(url,opt)=>new Promise(resolve=>requests.push({url,payload:JSON.parse(opt.body),resolve})),
        setInterval:(fn,ms)=>{intervals.push({fn,ms}); return intervals.length},clearInterval(id){intervals[id-1].fn=()=>{}},
        setTimeout:()=>1,clearTimeout(){},alert:()=>{}});
    vm.runInContext(code,ctx);
    const get=id=>elements.get(id);
    function advance(ms){now+=ms;intervals.find(x=>x.ms===1000)?.fn();}
    function beat(){intervals.find(x=>x.ms===30000)?.fn();}
    async function reply(index, status, data) {
        requests[index].resolve({ok:status>=200&&status<300,status,headers:{get:()=>status===204?null:typeof data==="string"?"text/plain":"application/json"},json:async()=>data,text:async()=>data});
        await new Promise(resolve=>setImmediate(resolve));
    }
    return {requests,get,form,advance,beat,reply,document,classes,lease:vm.runInContext("editLease",ctx)};
}
(async()=>{
    const h=harness();
    assert.equal(h.requests[0].url,"/~blocco/acquisisci");
    assert.equal(h.get("btn-save").disabled,true);
    await h.reply(0,200,{token:"first",base_revision:7,duration_seconds:300});
    assert.equal(h.get("btn-save").disabled,false);
    assert.equal(h.get("markdown-input").readOnly,false);
    h.advance(30000);h.beat();assert.equal(h.requests.length,1,"idle does not renew");
    h.form.handlers.input();h.advance(30000);h.beat();
    assert.equal(h.requests[1].url,"/~blocco/rinnova");
    assert.equal(h.get("btn-save").disabled,true);
    await h.reply(1,200,{duration_seconds:300});
    h.advance(30000);h.beat();assert.equal(h.requests.length,2,"one renewal per activity");
    h.get("markdown-input").value="Bozza non salvata";
    h.document.visibilityState="hidden";h.form.handlers.input();h.beat();assert.equal(h.requests.length,2);
    h.document.visibilityState="visible";
    h.advance(210000);assert.equal(h.classes.get("lock-warning"),true);
    h.advance(60000);assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    assert.equal(h.get("btn-edit-lock-retry").hidden,false);
    h.get("btn-edit-lock-retry").handlers.click();assert.equal(h.requests[2].payload.base_revision,7);
    await h.reply(2,409,"Revisione cambiata.");
    assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    h.get("btn-edit-lock-retry").handlers.click();await h.reply(3,200,{token:"second",base_revision:7,duration_seconds:300});
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    assert.equal(h.lease.beginSave(),true);
    assert.equal(h.lease.credentials().token,"second");
    h.form.handlers.input();h.beat();assert.equal(h.requests.length,4);
    h.lease.finishSave(false);assert.equal(h.get("btn-save").disabled,false);
    h.advance(250000);h.get("btn-edit-lock-retry").handlers.click();assert.equal(h.requests[4].url,"/~blocco/rinnova");
    await h.reply(4,500,"Errore");assert.equal(h.get("btn-save").disabled,false);
    const releasing=h.lease.release();assert.equal(h.requests[5].payload.token,"second");await h.reply(5,204,null);await releasing;
    assert.equal(h.get("btn-save").disabled,true);
    const c=harness("create");assert.equal(c.lease,null);assert.equal(c.requests.length,0);
    console.log("PASS: acquisition, idle, activity renewal, hidden tab, warning, expiry, draft preservation, failed and successful reacquisition, save exclusion, network error, release, create mode");
})().catch(e=>{console.error(e);process.exitCode=1});
