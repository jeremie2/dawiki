const vm = require("node:vm");
const fs = require("node:fs");
const assert = require("node:assert/strict");
const path = require("node:path");
const code = fs.readFileSync(path.join(__dirname, "../static/js/edit_lock.js"), "utf8");
const metadataCode = fs.readFileSync(path.join(__dirname, "../static/js/editor_metadata.js"), "utf8");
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
    for (const id of ["page-editor-form","edit-lock-status","edit-lock-countdown","btn-edit-lock-retry","btn-save","btn-cancel","markdown-input","revision-comment","page-custom-title","guide-metadata","metadata-forum-url","metadata-previous-count","metadata-selection-summary","metadata-category-summary"])
        elements.set(id,element(id));
    const form=elements.get("page-editor-form");
    const standard=Object.assign(element("standard"), { value:"24.04", checked:false, dataset:{releaseSupport:"standard"}, disabled:mode==="edit" });
    const previous=Object.assign(element("previous"), { value:"20.04", checked:true, dataset:{releaseSupport:"previous"}, disabled:mode==="edit" });
    const forum=elements.get("metadata-forum-url");
    forum.value="https://forum.ubuntu-it.org/viewtopic.php?t=1";
    forum.readOnly=mode==="edit";
    forum.reportValidity=()=>true;
    const category=Object.assign(element("category"), {value:"6",checked:false,disabled:mode==="edit"});
    elements.get("guide-metadata").querySelectorAll=selector=>selector.includes("category_ids")?[category]:[standard,previous];
    const btns=[element("bold")];
    form.querySelectorAll=()=>btns;
    form.dataset={mode,pageId:"1",baseRevision:"7",csrf:"csrf"};
    const document={getElementById: id=>elements.get(id), visibilityState:"visible",addEventListener(){}};
    const ctx=vm.createContext({document,window:{addEventListener(){}},Date:class extends Date { static now() { return now; } },performance:{now:()=>now},
        AbortController,fetch:(url,opt)=>new Promise(resolve=>requests.push({url,payload:JSON.parse(opt.body),resolve})),
        setInterval:(fn,ms)=>{intervals.push({fn,ms}); return intervals.length},clearInterval(id){intervals[id-1].fn=()=>{}},
        setTimeout:()=>1,clearTimeout(){},alert:()=>{}});
    vm.runInContext(metadataCode,ctx);
    vm.runInContext(code,ctx);
    const get=id=>elements.get(id);
    function advance(ms){now+=ms;intervals.find(x=>x.ms===1000)?.fn();}
    function beat(){intervals.find(x=>x.ms===30000)?.fn();}
    async function reply(index, status, data) {
        requests[index].resolve({ok:status>=200&&status<300,status,headers:{get:()=>status===204?null:typeof data==="string"?"text/plain":"application/json"},json:async()=>data,text:async()=>data});
        await new Promise(resolve=>setImmediate(resolve));
    }
    return {requests,get,form,advance,beat,reply,document,classes,standard,previous,category,forum,metadata:vm.runInContext("guideMetadata",ctx),lease:vm.runInContext("editLease",ctx)};
}
(async()=>{
    const h=harness();
    assert.equal(h.requests[0].url,"/~blocco/acquisisci");
    assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.standard.disabled,true);
    assert.equal(h.category.disabled,true);
    assert.equal(h.forum.readOnly,true);
    assert.equal(h.get("page-custom-title").readOnly,true);
    await h.reply(0,200,{token:"first",base_revision:7,duration_seconds:300});
    assert.equal(h.get("btn-save").disabled,false);
    assert.equal(h.get("markdown-input").readOnly,false);
    assert.equal(h.get("page-custom-title").readOnly,false);
    assert.equal(h.standard.disabled,false);
    assert.equal(h.category.disabled,false);
    assert.equal(h.forum.readOnly,false);
    assert.equal(h.metadata.hasChanges(),false);
    assert.equal(h.get("metadata-previous-count").textContent,"(1 selezionata)");
    h.advance(30000);h.beat();assert.equal(h.requests.length,1,"idle does not renew");
    h.standard.checked=true;h.standard.handlers.change();
    h.category.checked=true;h.category.handlers.change();
    h.forum.value="https://forum.ubuntu-it.org/viewtopic.php?t=2";
    assert.equal(h.metadata.hasChanges(),true);
    assert.match(h.get("metadata-selection-summary").textContent,/Include versioni precedenti/);
    h.form.handlers.change();h.advance(30000);h.beat();
    assert.equal(h.requests[1].url,"/~blocco/rinnova");
    assert.equal(h.get("btn-save").disabled,true);
    await h.reply(1,200,{duration_seconds:300});
    h.advance(30000);h.beat();assert.equal(h.requests.length,2,"one renewal per activity");
    h.get("markdown-input").value="Bozza non salvata";
    h.get("page-custom-title").value="Titolo non salvato";
    h.document.visibilityState="hidden";h.form.handlers.input();h.beat();assert.equal(h.requests.length,2);
    h.document.visibilityState="visible";
    h.advance(210000);assert.equal(h.classes.get("lock-warning"),true);
    h.advance(60000);assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.get("page-custom-title").readOnly,true);
    assert.equal(h.get("page-custom-title").value,"Titolo non salvato");
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    assert.equal(h.standard.disabled,true);
    assert.equal(h.forum.readOnly,true);
    assert.equal(h.category.checked,true);
    assert.equal(h.category.disabled,true);
    assert.equal(h.standard.checked,true);
    assert.equal(h.previous.checked,true);
    assert.match(h.forum.value,/t=2$/);
    assert.equal(h.get("btn-edit-lock-retry").hidden,false);
    h.get("btn-edit-lock-retry").handlers.click();assert.equal(h.requests[2].payload.base_revision,7);
    await h.reply(2,409,"Revisione cambiata.");
    assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    h.get("btn-edit-lock-retry").handlers.click();await h.reply(3,200,{token:"second",base_revision:7,duration_seconds:300});
    assert.equal(h.get("markdown-input").value,"Bozza non salvata");
    assert.equal(h.category.checked,true);
    assert.equal(h.category.disabled,false);
    assert.equal(h.standard.checked,true);
    assert.equal(h.previous.checked,true);
    assert.equal(h.standard.disabled,false);
    assert.equal(h.forum.readOnly,false);
    assert.equal(h.get("page-custom-title").readOnly,false);
    assert.equal(h.get("page-custom-title").value,"Titolo non salvato");
    assert.equal(h.lease.beginSave(),true);
    assert.equal(h.get("page-custom-title").readOnly,true);
    assert.equal(h.standard.disabled,true);
    assert.equal(h.forum.readOnly,true);
    assert.equal(h.category.disabled,true);
    assert.equal(h.lease.credentials().token,"second");
    h.form.handlers.input();h.beat();assert.equal(h.requests.length,4);
    h.lease.finishSave(false);assert.equal(h.get("page-custom-title").readOnly,false);assert.equal(h.get("page-custom-title").value,"Titolo non salvato");assert.equal(h.get("btn-save").disabled,false);assert.equal(h.standard.disabled,false);assert.equal(h.forum.value,"https://forum.ubuntu-it.org/viewtopic.php?t=2");
    h.advance(250000);h.get("btn-edit-lock-retry").handlers.click();assert.equal(h.requests[4].url,"/~blocco/rinnova");
    await h.reply(4,500,"Errore");assert.equal(h.get("btn-save").disabled,false);
    const releasing=h.lease.release();assert.equal(h.requests[5].payload.token,"second");await h.reply(5,204,null);await releasing;
    assert.equal(h.get("btn-save").disabled,true);
    assert.equal(h.standard.disabled,true);
    // Conflict contains an explicit UTC date; only the displayed message is local.
    const other = harness();
    const held = {
        code: "lock_held", nickname: "ciao", expires_at: "2026-12-07T09:14:08Z",
        message: "Pagina in modifica da ciao. Scadenza del blocco: 2026-12-07 09:14:08 UTC. Riprova più tardi."
    };
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    const expected = {
        "Europe/Rome": ["07/12/2026, 10:14:08", "07/07/2026, 11:14:08"],
        "America/New_York": ["07/12/2026, 04:14:08", "07/07/2026, 05:14:08"],
        "UTC": ["07/12/2026, 09:14:08", "07/07/2026, 09:14:08"]
    }[zone];
    await other.reply(0, 409, held);
    assert.match(other.get("edit-lock-status").textContent, /Pagina in modifica da ciao/);
    assert.match(other.get("edit-lock-status").textContent, /ora locale/);
    if (expected) assert.ok(other.get("edit-lock-status").textContent.includes(expected[0]));
    assert.equal(other.get("btn-save").disabled, true);
    assert.equal(other.lease.credentials().token, null);
    other.get("btn-edit-lock-retry").handlers.click();
    await other.reply(1, 409, {...held, expires_at: "2026-07-07T09:14:08Z"});
    if (expected) assert.ok(other.get("edit-lock-status").textContent.includes(expected[1]));
    other.get("btn-edit-lock-retry").handlers.click();
    await other.reply(2, 409, {...held, expires_at: "invalid"});
    assert.equal(other.get("edit-lock-status").textContent, held.message);
    other.get("btn-edit-lock-retry").handlers.click();
    await other.reply(3, 409, "Revisione cambiata.");
    assert.equal(other.get("edit-lock-status").textContent, "Revisione cambiata.");

    const c=harness("create");assert.equal(c.lease,null);assert.equal(c.requests.length,0);assert.equal(c.standard.disabled,false);
    console.log("PASS: acquisition, idle, activity renewal, hidden tab, warning, expiry, draft, title and metadata preservation, failed and successful reacquisition, save exclusion, network error, release, create mode");
})().catch(e=>{console.error(e);process.exitCode=1});
