const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const marked = require("../static/js/marked.umd.js");

const read = file => fs.readFileSync(path.join(__dirname, "..", file), "utf8");
const source = read("static/js/editor_images.js");
const template = read("templates/page_editor.html");
const css = read("static/css/wiki.css");

function harness(mode) {
    const ids = new Map(), requests = [], writes = [], previewUpdates = [];
    function element(id) {
        if (!ids.has(id)) ids.set(id, {
            id, value: "", checked: false, disabled: false, hidden: false,
            open: false, textContent: "", options: [], handlers: {}, files: [],
            addEventListener(name, fn) { this.handlers[name] = fn; },
            showModal() { this.open = true; },
            close() { this.open = false; this.handlers.close?.(); },
            focus() {},
            replaceChildren(...children) { this.options = children; this.value = ""; },
            append(child) { this.options.push(child); },
            querySelector(selector) { return element(id + selector); },
            click() { return this.handlers.click?.(); },
            change() { this.handlers.change?.(); },
        });
        return ids.get(id);
    }
    const edit = mode === "edit";
    const absent = new Set(edit ? [] : ["image-attachment", "image-refresh", "image-file", "image-upload", "image-upload-hint", "image-replacement", "image-replacement-confirm", "image-replacement-cancel"]);
    const textarea = {
        value: "Prima dopo", selectionStart: 6, selectionEnd: 10, readOnly: false,
        focus(){}, setSelectionRange(start, end) { this.selectionStart = start; this.selectionEnd = end; }
    };
    class FakeFormData {
        entries = [];
        append(key, value) { this.entries.push([key, value]); }
    }
    const document = {
        getElementById(id) { return absent.has(id) ? null : element(id); },
        createElement(tag) { return {tag, value: "", textContent: "", children: [], append(child) { this.children.push(child); }}; }
    };
    const context = vm.createContext({
        document, URL, AbortSignal, FormData: FakeFormData, marked,
        editorForm: { dataset: {mode, pagePath: "Hardware/Unità" } },
        markdownInput: textarea, editorWrapper: { classList: { contains: () => false } },
        saving: false,
        execInsert(markup, start, end) {
            writes.push(markup);
            textarea.value = textarea.value.slice(0, start) + markup + textarea.value.slice(end);
        },
        updatePreview() { previewUpdates.push(textarea.value); },
        fetch(url, settings) {
            return new Promise(resolve => requests.push({url, settings, resolve}));
        },
    });
    vm.runInContext(read("static/js/custom_tags.js"), context);
    vm.runInContext(read("static/js/attachment_confirmation.js"), context);
    vm.runInContext(source, context);
    function reply(request, data, status=200) {
        request.resolve({
            ok: status >= 200 && status < 300, status,
            headers: {get: () => "application/json"},
            json: async () => data,
        });
        return new Promise(resolve => setImmediate(resolve));
    }
    return {
        el: element, requests, writes, textarea, context, reply, previewUpdates,
        open: () => element("btn-img").click(),
    };
}

(async () => {
    for (const id of ["image-dialog","image-src","image-format","image-shadow","image-insert","image-upload"]) {
        assert.ok(template.includes('id="' + id + '"'));
    }
    assert.ok(template.includes('/static/js/editor_images.js'));
    assert.match(css, /\.wiki-content img\.img-shadow,\s*#preview img\.img-shadow/);

    const editor = harness("edit");
    const {el, requests, textarea, writes, reply} = editor;
    editor.open();
    assert.equal(el("image-dialog").open, true);
    assert.equal(el("image-format").value, "html");
    assert.equal(el("image-width").value, "400");
    assert.equal(el("image-align").value, "center");
    assert.equal(el("image-shadow").checked, false);
    assert.equal(requests[0].url, "/~allegati/Hardware/Unit%C3%A0?format=json");
    const local = "/~media/1/prova.png";
    const initialData = {
        attachments: [{file_name: "prova.png", url: local, size_label: "5 KiB"}],
        can_upload: true, csrf: "token", max_upload_bytes: 2097152, max_upload_label: "2 MiB",
    };
    await reply(requests[0], initialData);
    assert.equal(el("image-upload").disabled, false);
    assert.match(el("image-upload-hint").textContent, /2 MiB/);
    el("image-attachment").value = local;
    el("image-attachment").change();
    assert.equal(el("image-src").value, local);

    // Reject invalid sizes without touching the server or the draft.
    el("image-file").files = [{name: "large.png", size: 2097153}];
    await el("image-upload").click();
    assert.equal(requests.length, 1);
    assert.match(el("image-status").textContent, /dimensione massima/);
    const newFile = {name: "new.png", size: 1024};
    el("image-file").files = [newFile];
    const pending = el("image-upload").click();
    assert.equal(el("image-cancel").disabled, true);
    assert.equal(el("image-insert").disabled, true);
    assert.deepEqual(requests[1].settings.body.entries, [["csrf", "token"], ["file", newFile]]);
    assert.equal(requests[1].settings.method, "POST");
    await reply(requests[1], {message: "Esiste già un allegato."}, 409);
    await pending;
    assert.equal(textarea.value, "Prima dopo");
    assert.match(el("image-status").textContent, /Esiste già/);

    const pending2 = el("image-upload").click();
    const uploaded = "/~media/2/new.png";
    await reply(requests[2], {url: uploaded, file_name: "new.png"}, 201);
    await pending2;
    assert.equal(textarea.value, "Prima dopo");
    assert.equal(el("image-src").value, uploaded);
    assert.ok(el("image-attachment").options.some(option => option.value === uploaded));
    el("image-shadow").checked = true;
    el("image-alt").value = 'Test "A&B"';
    el("image-insert").click();
    assert.equal(el("image-dialog").open, false);
    assert.equal(writes.length, 1);
    assert.match(writes[0], /<div align="center">/);
    assert.match(writes[0], /class="img-shadow"/);
    assert.match(writes[0], /alt="Test &quot;A&amp;B&quot;"/);
    assert.match(writes[0], /width="400"/);
    assert.ok(textarea.value.startsWith("Prima \n\n<div"));
    assert.equal(editor.previewUpdates.length, 1);

    // A duplicate must never overwrite on the first click. The user sees the
    // affected pages and can cancel, or explicitly confirm using the same File.
    const duplicate = harness("edit");
    duplicate.open();
    await duplicate.reply(duplicate.requests[0], initialData);
    const chosen = {name: "prova.png", size: 1024};
    duplicate.el("image-file").files = [chosen];
    const conflict = {
        code: "replacement_required", message: "Conferma la sostituzione.",
        replacement: {file_name: chosen.name, token: "a".repeat(64), used_by: [
            {path:"Hardware/Unità", url:"/Hardware/Unit%C3%A0", this_page:true},
            {path:"AltraGuida", url:"/AltraGuida", this_page:false}
        ]}
    };
    let attempt = duplicate.el("image-upload").click();
    await duplicate.reply(duplicate.requests[1], conflict, 409);
    await attempt;
    assert.equal(duplicate.el("image-replacement").hidden, false);
    assert.equal(duplicate.el("image-upload").disabled, true);
    assert.equal(duplicate.el("image-insert").disabled, true);
    assert.equal(duplicate.el("image-replacement[data-replacement-pages]").options.length, 2);
    duplicate.el("image-replacement-cancel").click();
    assert.equal(duplicate.el("image-replacement").hidden, true);
    assert.equal(duplicate.requests.length, 2);
    attempt = duplicate.el("image-upload").click();
    await duplicate.reply(duplicate.requests[2], conflict, 409);
    await attempt;
    attempt = duplicate.el("image-replacement-confirm").click();
    assert.deepEqual(duplicate.requests[3].settings.body.entries, [
        ["csrf", "token"], ["confirmation", "a".repeat(64)], ["file", chosen]
    ]);
    const changed = {...conflict, replacement: {...conflict.replacement, token: "b".repeat(64), used_by: []}};
    await duplicate.reply(duplicate.requests[3], changed, 409);
    await attempt;
    assert.equal(duplicate.el("image-replacement").hidden, false);
    assert.match(duplicate.el("image-replacement[data-replacement-usage]").textContent, /Nessun riferimento/);
    assert.equal(duplicate.requests.length, 4); // no automatic retry
    attempt = duplicate.el("image-replacement-confirm").click();
    assert.equal(duplicate.requests[4].settings.body.entries[1][1], "b".repeat(64));
    await duplicate.reply(duplicate.requests[4], {url: local, file_name: chosen.name, replaced: true}, 201);
    await attempt;
    assert.equal(duplicate.el("image-replacement").hidden, true);
    assert.equal(duplicate.el("image-src").value, local);
    assert.match(duplicate.el("image-status").textContent, /cestino/);
    assert.equal(duplicate.textarea.value, "Prima dopo");

    // A lost editor lease must not insert anything, even from an open modal.
    editor.open();
    await reply(requests[3], initialData);
    textarea.readOnly = true;
    el("image-src").value = local;
    el("image-insert").click();
    assert.equal(writes.length, 1);
    assert.match(el("image-status").textContent, /blocco/);
    el("image-cancel").click();

    // A new page has no attachment owner yet; an existing URL still works.
    const fresh = harness("create");
    fresh.open();
    assert.equal(fresh.requests.length, 0);
    fresh.el("image-format").value = "markdown";
    fresh.el("image-format").change();
    assert.equal(fresh.el("image-html-options").hidden, true);
    fresh.el("image-src").value = local;
    fresh.el("image-alt").value = "Test [A]";
    fresh.el("image-insert").click();
    assert.equal(fresh.writes[0], "![Test \\[A\\]](/~media/1/prova.png)");
    assert.match(marked.parse(fresh.writes[0]), /alt="Test \[A\]"/);

    // Markup construction rejects unusual schemes and escapes literal HTML.
    const build = vm.runInContext("buildEditorImageMarkup", fresh.context);
    const params = {src: local, alt:"", format:"html", width:"", align:"", shadow:false};
    assert.equal(build(params), '<img src="/~media/1/prova.png" alt="">');
    assert.throws(() => build({...params, src:"javascript:alert(1)"}), /HTTP/);
    assert.throws(() => build({...params, src:"/a\nb.png"}), /URL/);
    assert.throws(() => build({...params, width:"400.5"}), /larghezza/);
    assert.throws(() => build({...params, align:'x" onclick="bad'}), /allineamento/);
    const md = build({...params, format:"markdown", src:"https://example.invalid/a(b).png?x=1&y=2", alt:"[A] & B"});
    const rendered = marked.parse(md);
    assert.match(rendered, /src="https:\/\/example\.invalid\/a\(b\)\.png\?x=1&amp;y=2"/);
    assert.match(rendered, /alt="\[A\] &amp; B"/);
    console.log("PASS: image dialog, safe markup, HTML/Markdown, optional shadow, upload lifecycle, draft/lease preservation, create mode");
})().catch(error => { console.error(error); process.exitCode = 1; });
