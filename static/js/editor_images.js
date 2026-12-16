// The image button keeps uploads independent of the page's unsaved draft.
// Only the explicit Insert action changes the Markdown.
function buildEditorImageMarkup({ src, alt, format, width, align, shadow }) {
    src = src.trim();
    if (!src || /[\s\x00-\x1f\x7f<>\\]/.test(src)) {
        throw new Error("Inserisci un URL valido, senza spazi.");
    }
    let resolved;
    try {
        resolved = new URL(src, "https://dawiki.invalid/");
    } catch {
        throw new Error("Inserisci un URL valido.");
    }
    if (!["http:", "https:"].includes(resolved.protocol)) {
        throw new Error("Usa un percorso relativo o un URL HTTP/HTTPS.");
    }
    if (format === "markdown") {
        // Escape CommonMark punctuation in literal alternative text. Angle
        // destinations allow parentheses without changing the address.
        const label = alt.replace(/[!-/:-@\[-`{-~]/g, "\\$&");
        const destination = src.replace(/&/g, "&amp;");
        const url = /^[A-Za-z0-9._~:/?#%+=@,-]+$/.test(src) ? destination : '<' + destination + '>';
        return '![' + label + '](' + url + ')';
    }
    if (format !== "html" || !["", "left", "center", "right"].includes(align)) {
        throw new Error("Formato o allineamento non valido.");
    }
    if (width !== "" && (!/^\d+$/.test(width) || Number(width) < 1 || Number(width) > 8192)) {
        throw new Error("La larghezza deve essere compresa tra 1 e 8192 px (oppure vuota).");
    }
    const img = '<img src="' + escapeWikiHtml(src) + '" alt="' + escapeWikiHtml(alt) + '"' +
        (width ? ' width="' + Number(width) + '"' : '') +
        (shadow ? ' class="img-shadow"' : '') + '>';
    return align ? '\n\n<div align="' + align + '">\n  ' + img + '\n</div>\n\n' : img;
}

(() => {
    const byId = id => document.getElementById(id);
    const dialog = byId("image-dialog");
    if (!dialog) return;
    const toolbar = byId("btn-img");
    const src = byId("image-src");
    const alt = byId("image-alt");
    const format = byId("image-format");
    const width = byId("image-width");
    const align = byId("image-align");
    const shadow = byId("image-shadow");
    const htmlOptions = byId("image-html-options");
    const insert = byId("image-insert");
    const cancel = byId("image-cancel");
    const status = byId("image-status");
    const list = byId("image-attachment");
    const refresh = byId("image-refresh");
    const file = byId("image-file");
    const upload = byId("image-upload");
    const hint = byId("image-upload-hint");
    const replacementPanel = byId("image-replacement");
    const replacementConfirm = byId("image-replacement-confirm");
    const replacementCancel = byId("image-replacement-cancel");
    const warning = hint?.textContent || "";
    const endpoint = list
        ? "/~allegati/" + editorForm.dataset.pagePath.split("/").map(encodeURIComponent).join("/") + "?format=json"
        : null;

    let start = 0, end = 0, generation = 0;
    let loading = false, uploading = false, csrf = null, maxBytes = 0;
    let pending = null;
    function clearReplacement() {
        pending = null;
        if (replacementPanel) replacementPanel.hidden = true;
    }

    function editable() {
        return !markdownInput.readOnly && !toolbar.disabled && !saving;
    }
    function note(message) {
        status.textContent = message;
    }
    function controls() {
        insert.disabled = uploading || Boolean(pending);
        cancel.disabled = uploading;
        if (list) {
            list.disabled = loading || uploading || list.options.length <= 1;
            refresh.disabled = loading || uploading;
            file.disabled = loading || uploading || !csrf;
            upload.disabled = loading || uploading || !csrf || Boolean(pending);
            replacementConfirm.disabled = uploading || loading || !csrf || !pending;
            replacementCancel.disabled = uploading;
        }
    }
    function option(url, label) {
        const node = document.createElement("option");
        node.value = url;
        node.textContent = label;
        return node;
    }
    function clearList(label) {
        list.replaceChildren(option("", label));
    }

    async function loadList() {
        if (!endpoint || uploading) return;
        clearReplacement();
        const requestGeneration = ++generation;
        loading = true;
        csrf = null;
        maxBytes = 0;
        clearList("Caricamento elenco…");
        controls();
        note("");
        try {
            const response = await fetch(endpoint, { cache: "no-store", signal: AbortSignal.timeout(10000) });
            const data = await readAttachmentJson(response);
            if (!dialog.open || requestGeneration !== generation) return;
            if (!Array.isArray(data.attachments)) throw new Error("Elenco allegati non valido.");
            clearList(data.attachments.length ? "Scegli un allegato…" : "Nessun allegato presente");
            for (const item of data.attachments) {
                list.append(option(item.url, item.file_name + " (" + item.size_label + ")"));
            }
            if ([...list.options].some(item => item.value === src.value)) list.value = src.value;
            if (data.can_upload && typeof data.csrf === "string" && Number.isSafeInteger(data.max_upload_bytes)
                && data.max_upload_bytes > 0) {
                csrf = data.csrf;
                maxBytes = data.max_upload_bytes;
                hint.textContent = "PNG, JPEG, GIF o WebP; massimo " + data.max_upload_label + " per file. Utilizza lettere senza accenti, numeri, punti, trattini e underscore nel nome. " + warning;
            } else {
                hint.textContent = warning;
                note("Non hai i permessi per caricare nuovi allegati.");
            }
        } catch (error) {
            if (!dialog.open || requestGeneration !== generation) return;
            clearList("Elenco non disponibile");
            note("Impossibile aggiornare l'elenco. " + error.message);
        } finally {
            if (requestGeneration === generation) {
                loading = false;
                controls();
            }
        }
    }

    function updateFormat() {
        htmlOptions.hidden = format.value === "markdown";
    }
    format.addEventListener("change", updateFormat);
    toolbar.addEventListener("click", () => {
        if (!editable() || dialog.open) return;
        start = markdownInput.selectionStart;
        end = markdownInput.selectionEnd;
        src.value = "";
        alt.value = "";
        format.value = "html";
        width.value = "400";
        align.value = "center";
        shadow.checked = false;
        updateFormat();
        note("");
        if (file) file.value = "";
        dialog.showModal();
        src.focus();
        loadList();
    });

    cancel.addEventListener("click", () => {
        if (!uploading) dialog.close();
    });
    dialog.addEventListener("cancel", event => {
        if (uploading) event.preventDefault();
    });
    dialog.addEventListener("close", () => {
        generation++;
        clearReplacement();
        loading = false;
        controls();
    });

    if (list) {
        refresh.addEventListener("click", loadList);
        list.addEventListener("change", () => {
            if (list.value) src.value = list.value;
        });
        src.addEventListener("input", () => {
            list.value = [...list.options].some(item => item.value === src.value) ? src.value : "";
        });
        async function sendUpload(confirmation = null) {
            if (uploading || loading || !csrf) return;
            if (!editable()) {
                note("Il blocco di modifica non è attivo. Chiudi la finestra e riacquisiscilo.");
                return;
            }
            const selected = file.files[0];
            if (!selected) {
                note("Seleziona un file da caricare.");
                return;
            }
            if (selected.size === 0 || selected.size > maxBytes) {
                note("Il file è vuoto o supera la dimensione massima consentita.");
                return;
            }
            clearReplacement();
            uploading = true;
            controls();
            note("Caricamento in corso…");
            try {
                const body = new FormData();
                body.append("csrf", csrf); // The server checks this before reading file bytes.
                if (confirmation) body.append("confirmation", confirmation);
                body.append("file", selected);
                const response = await fetch(endpoint, {
                    method: "POST", body, signal: AbortSignal.timeout(120000)
                });
                const data = await readAttachmentJson(response);
                if (typeof data.url !== "string" || typeof data.file_name !== "string") {
                    throw new Error("Risposta di caricamento non valida.");
                }
                if (list.options.length === 1) clearList("Scegli un allegato…");
                const label = typeof data.size_label === "string"
                    ? data.file_name + " (" + data.size_label + ")" : data.file_name;
                const existing = [...list.options].find(item => item.value === data.url);
                if (existing) existing.textContent = label;
                else list.append(option(data.url, label));
                list.value = data.url;
                src.value = data.url;
                file.value = "";
                const result = data.replaced ? "Immagine sostituita. Originale conservato nel cestino." : "Immagine caricata.";
                note(result + (editable()
                    ? " Premi Inserisci per aggiungerla al testo."
                    : " Riacquisisci il blocco prima di inserirla nel testo."));
            } catch (error) {
                if (error.replacement && error.replacement.file_name === selected.name && editable()) {
                    try {
                        showAttachmentReplacement(replacementPanel, error.replacement);
                        pending = { selected, token: error.replacement.token };
                        note(error.message);
                    } catch (invalid) {
                        note(invalid.message);
                    }
                } else {
                    note(error.message + " Controlla l'elenco prima di riprovare.");
                }
            } finally {
                uploading = false;
                controls();
            }
        }
        upload.addEventListener("click", () => { if (!pending) return sendUpload(); });
        replacementConfirm.addEventListener("click", () => {
            if (!pending || pending.selected !== file.files[0]) {
                clearReplacement();
                controls();
                return;
            }
            return sendUpload(pending.token);
        });
        replacementCancel.addEventListener("click", () => {
            clearReplacement();
            note("Sostituzione annullata.");
            controls();
        });
        file.addEventListener("change", () => { clearReplacement(); note(""); controls(); });
    }

    insert.addEventListener("click", () => {
        if (uploading || pending) return;
        if (!editable()) {
            note("Il blocco di modifica non è attivo. Chiudi la finestra e riacquisiscilo.");
            return;
        }
        let markup;
        try {
            markup = buildEditorImageMarkup({
                src: src.value, alt: alt.value, format: format.value,
                width: width.value, align: align.value, shadow: shadow.checked
            });
        } catch (error) {
            note(error.message);
            return;
        }
        dialog.close();
        // In the preview-only view, make the textarea visible before focusing it.
        if (editorWrapper.classList.contains("only-preview")) changeView("split-view", btnSplit);
        markdownInput.focus();
        execInsert(markup, start, end);
        markdownInput.setSelectionRange(start + markup.length, start + markup.length);
        updatePreview();
    });
})();
