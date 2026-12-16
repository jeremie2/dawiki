const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../static/js/attachment_list.js"), "utf8");

function fixture(clipboard) {
    const field = {
        value: "/~media/123/picture.png",
        focused: false,
        selected: false,
        focus() { this.focused = true; },
        select() { this.selected = true; },
    };
    const status = { textContent: "" };
    const button = {
        hidden: true,
        dataset: { copyUrl: "attachment-url-1" },
        closest: () => ({ querySelector: () => status }),
        addEventListener(event, callback) {
            assert.equal(event, "click");
            this.click = callback;
        },
    };
    const document = {
        querySelectorAll: () => [button],
        getElementById: (id) => id === "attachment-url-1" ? field : null,
    };
    vm.runInNewContext(source, { document, navigator: { clipboard } });
    assert.equal(button.hidden, false);
    return { field, status, button };
}

const confirmationSource = fs.readFileSync(path.join(__dirname, "../static/js/attachment_confirmation.js"), "utf8");

function uploadFixture() {
    const ids = new Map(), requests = [], redirects = [];
    function el(id) {
        if (!ids.has(id)) ids.set(id, {
            hidden: true, disabled: false, textContent: "", children: [], events: {},
            addEventListener(event, callback) { this.events[event] = callback; },
            querySelector(selector) {
                if (selector === '[name="confirmation"]') return null;
                return el(id + selector);
            },
            replaceChildren() { this.children = []; },
            append(child) { this.children.push(child); },
            focus() {},
        });
        return ids.get(id);
    }
    const form = el("attachment-upload-form");
    form.elements = {csrf: {value:"csrf"}};
    form.action = "https://dawiki.invalid/~allegati/Owner";
    const selected = {name:"picture.png", size:100};
    el("attachment-file").files = [selected];
    const context = vm.createContext({
        document: {querySelectorAll: () => [], getElementById: el, createElement: el},
        navigator: {},
        window: {location: {assign(url) { redirects.push(url); }}},
        AbortSignal,
        FormData: class {
            entries = [];
            append(name, value) { this.entries.push([name, value]); }
        },
        fetch(url, options) { return new Promise(resolve => requests.push({url,options,resolve})); }
    });
    vm.runInContext(confirmationSource, context);
    vm.runInContext(source, context);
    return {
        el, requests, redirects, selected,
        submit: () => form.events.submit({preventDefault(){}}),
        cancel: () => el("attachment-replacement-cancel").events.click({preventDefault(){}}),
        reply(i, status, data) {
            requests[i].resolve({ok:status < 400, status,
                headers:{get: () => "application/json"}, json:async () => data});
        }
    };
}

(async () => {
    let copied = "";
    const success = fixture({ writeText: async (value) => { copied = value; } });
    await success.button.click();
    assert.equal(copied, success.field.value);
    assert.equal(success.status.textContent, "URL copiato.");
    assert.equal(success.field.selected, false);

    for (const clipboard of [undefined, { writeText: async () => { throw new Error("blocked"); } }]) {
        const failed = fixture(clipboard);
        await failed.button.click();
        assert.equal(failed.field.focused, true);
        assert.equal(failed.field.selected, true);
        assert.match(failed.status.textContent, /URL selezionato/);
    }

    const upload = uploadFixture();
    let pending = upload.submit();
    assert.deepEqual(upload.requests[0].options.body.entries, [
        ["csrf","csrf"], ["file",upload.selected]
    ]);
    const conflict = {code:"replacement_required", message:"Conferma la sostituzione.",
        replacement:{file_name:upload.selected.name, token:"a".repeat(64), used_by:[
            {path:"Other", url:"/Other", this_page:false}
        ]}};
    upload.reply(0, 409, conflict);
    await pending;
    assert.equal(upload.el("attachment-replacement").hidden, false);
    assert.equal(upload.el("attachment-submit").textContent, "Sostituisci");
    assert.equal(upload.el("attachment-replacement[data-replacement-pages]").children.length, 1);
    upload.cancel();
    assert.equal(upload.el("attachment-replacement").hidden, true);
    assert.equal(upload.requests.length, 1);
    pending = upload.submit();
    upload.reply(1, 409, conflict);
    await pending;
    pending = upload.submit();
    assert.deepEqual(upload.requests[2].options.body.entries, [
        ["csrf","csrf"], ["confirmation","a".repeat(64)], ["file",upload.selected]
    ]);
    upload.reply(2, 201, {file_name:"picture.png", url:"/~media/1/picture.png", replaced:true});
    await pending;
    assert.deepEqual(upload.redirects, ["https://dawiki.invalid/~allegati/Owner?replaced=1"]);
    console.log("PASS: copy URL, manual-selection fallback, replacement confirmation/cancel and successful redirect");
})().catch(error => { console.error(error); process.exitCode = 1; });
