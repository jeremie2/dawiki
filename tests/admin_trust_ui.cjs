const vm = require("node:vm");
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");
const code = fs.readFileSync(path.join(__dirname, "../static/js/admin_trust.js"), "utf8");

function element() {
    return {
        checked: false, hidden: true, indeterminate: false, handlers: {},
        addEventListener(name, fn) { this.handlers[name] = fn; },
        focus() { this.focused = true; }
    };
}
const all = element(), form = element(), a = element(), b = element();
const label = element(), fallback = element(), window = element();
form.querySelectorAll = () => [a,b];
const elements = {"admin-trust-form":form,"admin-trust-all":all,
    "admin-trust-all-label":label,"admin-trust-select-label":fallback};
vm.runInNewContext(code, {document:{getElementById:id=>elements[id]},window});
assert.equal(label.hidden,false);
assert.equal(fallback.hidden,true);
let prevented = false;
form.handlers.submit({preventDefault(){prevented=true;}});
assert.equal(prevented,true);
assert.equal(a.focused,true);
a.checked = true;
a.handlers.change();
assert.equal(all.indeterminate,true);
assert.equal(all.checked,false);
all.checked = true;
all.handlers.change();
assert.equal(a.checked,true);
assert.equal(b.checked,true);
assert.equal(all.indeterminate,false);
prevented = false;
form.handlers.submit({preventDefault(){prevented=true;}});
assert.equal(prevented,false);
all.checked = false;
all.handlers.change();
assert.equal(a.checked,false);
assert.equal(b.checked,false);
b.checked = true;
window.handlers.pageshow();
assert.equal(all.indeterminate,true);
vm.runInNewContext(code, {document:{getElementById:()=>null},window});
console.log("PASS: page-only select all, mixed selection, empty-submit prevention and no-form fallback");
