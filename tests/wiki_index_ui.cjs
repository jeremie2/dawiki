const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const marked = require("../static/js/marked.umd.js");
const context = vm.createContext({ marked });
vm.runInContext(fs.readFileSync(path.join(__dirname, "../static/js/custom_tags.js"), "utf8"), context);
const preview = vm.runInContext("renderWikiPreview", context);
const headings = "\n\n# Uno\n\n## Due\n\n### Tre";

// All supported index depths and consecutive tags.
for (const [tag, depth] of [["[IND]", 1], ["[IND-2]", 2], ["[IND-3]", 3]]) {
    assert.match(preview(tag + headings), new RegExp('data-wiki-index="' + depth + '"'));
}
const consecutive = preview("[IND]\n[IND-3]\n[IND-2]" + headings);
assert.equal((consecutive.match(/data-wiki-index=/g) || []).length, 1);
assert.match(consecutive, /data-wiki-index="3"/);
assert.doesNotMatch(consecutive, /\[IND/);
const separate = preview("[IND]\n\n[IND-3]" + headings);
assert.equal((separate.match(/data-wiki-index=/g) || []).length, 1);
assert.match(separate, /data-wiki-index="3"/);

// No replacement in code, ordinary prose, mixed paragraphs or without headings.
for (const source of [
    "```\n[IND]\n```" + headings,
    "`[IND-3]`" + headings,
    "Introduzione\n[IND]" + headings,
    "[UBU 24.04]\n[IND]" + headings,
    "[IND]",
]) {
    const html = preview(source);
    assert.doesNotMatch(html, /data-wiki-index=/);
    assert.match(html, /\[IND/);
}

// Retired tags use ordinary Markdown semantics, not custom alerts.
// Marked can linkify a bare URL; compare against its ordinary rendering.
const retired = "[UBU 24.04]\n[FORUM https://forum.ubuntu-it.org/viewtopic.php?t=1]";
assert.equal(preview(retired), marked.parse(retired));
assert.doesNotMatch(preview(retired), /ubuntu-alert|link-forum-box/);
assert.match(preview(retired + "\n\n[IND-2]" + headings), /data-wiki-index="2"/);

// Ensure generated links and ids still match the selected headings.
const fakeHeadings = [
    {tagName: "H1", textContent: "Uno & due"},
    {tagName: "H2", textContent: "Tre"},
];
const toc = vm.runInContext("generateTocOl", context)(fakeHeadings);
assert.match(toc, /href="#heading-paragraph-0">Uno &amp; due/);
assert.match(toc, /href="#heading-paragraph-1">Tre/);
assert.equal(fakeHeadings[0].id, "heading-paragraph-0");
assert.equal(fakeHeadings[1].id, "heading-paragraph-1");

// All three explicit alignments survive the actual Marked preview renderer.
const table = preview("| Left | Center | Right | Default |\n| :--- | :---: | ---: | --- |\n| A | B | C | D |");
for (const [align, heading, cell] of [["left", "Left", "A"], ["center", "Center", "B"], ["right", "Right", "C"]]) {
    assert.ok(table.includes(`<th align="${align}">${heading}</th>`));
    assert.ok(table.includes(`<td align="${align}">${cell}</td>`));
}
assert.ok(table.includes("<th>Default</th>"));
assert.ok(table.includes("<td>D</td>"));
// The stylesheet must override its default left-alignment in both views.
const css = fs.readFileSync(path.join(__dirname, "../static/css/wiki.css"), "utf8");
for (const align of ["left", "center", "right"]) {
    assert.ok(css.includes(`.wiki-content :is(th, td)[align="${align}" i],\n#preview :is(th, td)[align="${align}" i] {\n    text-align: ${align};`));
}

const template = fs.readFileSync(path.join(__dirname, "../templates/page_editor.html"), "utf8");
const editor = fs.readFileSync(path.join(__dirname, "../static/js/editor_n_buttons.js"), "utf8");
for (const name of ["btn-ubu-version", "btn-link-forum"]) {
    assert.ok(!template.includes(name));
    assert.ok(!editor.includes(name));
}
for (const level of [1, 2, 3]) {
    assert.ok(template.includes('id="btn-menu-' + level + '"'));
    assert.ok(editor.includes("getElementById('btn-menu-" + level + "')"));
}
console.log("Wiki index, retired tags and Markdown table alignment: OK");
