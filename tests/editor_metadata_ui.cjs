const vm = require("node:vm");
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");

const readScript = name => fs.readFileSync(path.join(__dirname, "../static/js", name), "utf8");
const metadataCode = readScript("editor_metadata.js");
const editorCode = readScript("editor_n_buttons.js");
const template = fs.readFileSync(path.join(__dirname, "../templates/page_editor.html"), "utf8");

// The native details element starts closed, and all checkboxes stay inside it.
const categoryPanel = template.match(/<details\b[^>]*id="metadata-categories"[^>]*>([\s\S]*?)<\/details>/);
assert.ok(categoryPanel, "category selector is a native disclosure");
assert.ok(!/\bopen\b/.test(categoryPanel[0].split(">")[0]), "starts collapsed");
assert.match(categoryPanel[1], /<summary>[^<]*<span id="metadata-category-summary"/);
assert.match(categoryPanel[1], /name="category_ids"/);

// Exercises the actual editor scripts, without a server or browser dependency.
function harness(mode) {
    const elements = new Map();
    const requests = [];
    const alerts = [];
    const confirmations = [];
    let confirmResult = false;
    let validity = true;
    let validityChecks = 0;
    let releases = 0;
    let saves = 0;
    let finishes = [];
    function element(id) {
        if (!elements.has(id)) {
            elements.set(id, {
                id, value:"", checked:false, disabled:false, readOnly:false,
                dataset:{}, handlers:{}, textContent:"", innerHTML:"",
                addEventListener(name, fn) { this.handlers[name] = fn; },
                classList:{add(){},remove(){}},
                focus(){},blur(){},setSelectionRange(){},
                reportValidity(){validityChecks++;return validity;}
            });
        }
        return elements.get(id);
    }
    const form = element("page-editor-form");
    form.dataset = {mode, pagePath:"Prova"};
    const forum = element("metadata-forum-url");
    const standard = Object.assign(element("standard"), {value:"24.04",dataset:{releaseSupport:"standard"},checked:false});
    const previous = Object.assign(element("previous"), {value:"20.04",dataset:{releaseSupport:"previous"},checked:mode==="edit"});
    const hardware = Object.assign(element("hardware"), {value:"6",checked:mode==="edit"});
    const review = Object.assign(element("review"), {value:"19",checked:false});
    element("guide-metadata").querySelectorAll = selector =>
        selector.includes("category_ids") ? [hardware, review] : [standard, previous];
    element("markdown-input").value = "Testo";
    if (mode === "create") element("page-path").value = "Prova";
    if (mode === "edit") forum.value = "https://forum.ubuntu-it.org/viewtopic.php?t=1";
    const editLease = mode === "edit" ? {
        beginSave(){saves++;element("page-custom-title").readOnly=true;return true;},
        credentials(){return {page_id:7,base_revision:2,token:"lease",csrf:"csrf"};},
        finishSave(saved){finishes.push(saved);guide.setEditable(!saved);element("page-custom-title").readOnly=saved;},
        invalidate(){guide.setEditable(false);},
        async release(){releases++;guide.setEditable(false);}
    } : null;
    const window = {
        location:{href:""},
        confirm(message){confirmations.push(message);return confirmResult;},
        scrollTo(){}
    };
    const document = {
        getElementById(id){return id === "page-path" && mode==="edit" ? null : element(id);}
    };
    const ctx = vm.createContext({
        document, window, editLease,
        renderWikiPreview:v=>v,
        generateTableOfContents(){},
        DOMPurify:{sanitize:v=>v},
        console,
        alert:message=>alerts.push(message),
        fetch:(url, options)=>new Promise(resolve=>requests.push({
            url, payload:JSON.parse(options.body), resolve
        }))
    });
    vm.runInContext(metadataCode,ctx);
    const guide=vm.runInContext("guideMetadata",ctx);
    vm.runInContext(editorCode,ctx);
    function respond(index,status,data) {
        requests[index].resolve({
            ok:status>=200&&status<300,status,
            headers:{get:()=>typeof data==="string"?"text/plain":"application/json"},
            text:async()=>data,json:async()=>data
        });
    }
    return {
        guide, forum, standard, previous, hardware, review, element, requests, alerts, confirmations, window,
        setValid:value=>{validity=value;}, getValidityChecks:()=>validityChecks,
        setConfirm:value=>{confirmResult=value;},getReleases:()=>releases,getSaves:()=>saves,
        getFinishes:()=>finishes,
        save:()=>element("btn-save").handlers.click(),
        cancel:()=>element("btn-cancel").handlers.click(), respond
    };
}

(async()=>{
    const c=harness("create");
    assert.equal(c.guide.hasChanges(),false);
    assert.equal(c.element("metadata-category-summary").textContent,"(0 selezionate · si consiglia almeno una categoria)");
    c.hardware.checked=true;c.hardware.handlers.change();
    assert.equal(c.guide.hasChanges(),true,"category-only edits count as a dirty draft");
    assert.equal(c.element("metadata-category-summary").textContent,"(1 selezionata)");
    c.review.checked=true;c.review.handlers.change();
    assert.equal(c.element("metadata-category-summary").textContent,"(2 selezionate)");
    assert.equal(c.element("metadata-selection-summary").textContent,"Nessuna versione indicata.");
    c.standard.checked=true;c.standard.handlers.change();
    assert.equal(c.guide.hasChanges(),true);
    assert.match(c.element("metadata-selection-summary").textContent,/Tutte in supporto standard/);
    c.previous.checked=true;c.previous.handlers.change();
    assert.match(c.element("metadata-selection-summary").textContent,/Include versioni precedenti/);
    assert.equal(c.element("metadata-previous-count").textContent,"(1 selezionata)");
    c.standard.checked=false;c.standard.handlers.change();
    assert.match(c.element("metadata-selection-summary").textContent,/Solo versioni fuori dal supporto standard/);
    c.forum.value="https://forum.ubuntu-it.org/viewtopic.php?t=123";
    c.setValid(false);
    await c.save();
    assert.equal(c.requests.length,0);
    assert.equal(c.getValidityChecks(),1);
    c.setValid(true);
    c.element("page-custom-title").value="Schede video AMD";
    c.element("metadata-categories").open=false;
    const failed=c.save();
    assert.equal(c.requests[0].url,"/~nuova");
    assert.equal(c.requests[0].payload.custom_title,"Schede video AMD");
    assert.equal(c.element("page-custom-title").readOnly,true);
    assert.deepEqual(c.requests[0].payload.metadata,{versions:["20.04"],forum_url:c.forum.value,category_ids:[6,19]});
    assert.equal(c.previous.disabled,true);
    assert.equal(c.hardware.disabled,true);
    assert.equal(c.review.disabled,true);
    assert.equal(c.forum.readOnly,true);
    c.respond(0,400,"Indirizzo forum non valido.");
    await failed;
    assert.equal(c.element("page-custom-title").readOnly,false);
    assert.equal(c.element("page-custom-title").value,"Schede video AMD");
    assert.equal(c.alerts.at(-1),"Indirizzo forum non valido.");
    assert.equal(c.previous.checked,true);
    assert.equal(c.previous.disabled,false);
    assert.equal(c.hardware.disabled,false);
    assert.equal(c.hardware.checked,true);
    assert.equal(c.review.checked,true);
    assert.equal(c.forum.readOnly,false);
    assert.match(c.forum.value,/t=123$/);
    c.previous.checked=false;c.previous.handlers.change();c.forum.value="";
    c.hardware.checked=false;c.hardware.handlers.change();c.review.checked=false;c.review.handlers.change();
    assert.equal(c.guide.hasChanges(),false);
    c.element("page-custom-title").value="";
    const empty=c.save();
    assert.equal(c.requests[1].payload.custom_title,"");
    assert.deepEqual(c.requests[1].payload.metadata,{versions:[],forum_url:"",category_ids:[]});
    c.respond(1,200,{redirect_url:"/Prova"});await empty;
    assert.equal(c.window.location.href,"/Prova");

    const e=harness("edit");
    assert.equal(e.guide.hasChanges(),false);
    assert.equal(e.element("metadata-category-summary").textContent,"(1 selezionata)", "saved category counted without opening the panel");
    e.element("page-custom-title").value="Titolo modificato";
    await e.cancel();
    assert.equal(e.confirmations.length,1,"title-only changes trigger confirmation");
    assert.equal(e.getReleases(),0);
    e.element("page-custom-title").value="";
    e.review.checked=true;e.review.handlers.change();
    await e.cancel();
    assert.equal(e.confirmations.length,2,"metadata-only changes trigger confirmation");
    assert.equal(e.getReleases(),0,"declined cancellation does not release the lease");
    e.standard.checked=true;e.standard.handlers.change();
    e.hardware.checked=false;e.hardware.handlers.change();
    e.element("page-custom-title").value="Titolo modificato";
    const edit=e.save();
    assert.equal(e.getSaves(),1);
    assert.equal(e.requests[0].url,"/~modifica/Prova");
    assert.equal(e.requests[0].payload.custom_title,"Titolo modificato");
    assert.deepEqual(e.requests[0].payload.metadata,{versions:["24.04","20.04"],forum_url:e.forum.value,category_ids:[19]});
    assert.equal(e.requests[0].payload.token,"lease");
    assert.equal(e.requests[0].payload.base_revision,2);
    assert.equal(e.standard.disabled,true);
    assert.equal(e.review.disabled,true);
    e.respond(0,400,"Indirizzo non valido.");await edit;
    assert.deepEqual(e.getFinishes(),[false]);
    assert.equal(e.element("page-custom-title").value,"Titolo modificato");
    assert.equal(e.element("page-custom-title").readOnly,false);
    assert.equal(e.standard.checked,true);
    assert.equal(e.previous.checked,true);
    assert.equal(e.standard.disabled,false);
    assert.equal(e.review.disabled,false);
    assert.equal(e.review.checked,true);
    assert.equal(e.hardware.checked,false);
    e.setConfirm(true);await e.cancel();
    assert.equal(e.getReleases(),1);
    assert.equal(e.window.location.href,"/Prova");
    console.log("PASS: custom titles, metadata and category groups, dirty state, validation, creation/edit JSON, explicit clearing, failed save, preserved values and cancel");
})().catch(error=>{console.error(error);process.exitCode=1});
