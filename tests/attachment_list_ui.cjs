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

    console.log("PASS: copy URL and manual-selection fallback");
})().catch(error => { console.error(error); process.exitCode = 1; });
