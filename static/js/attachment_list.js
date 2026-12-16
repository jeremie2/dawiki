// The URL is selectable without JavaScript. Enhance with clipboard copy when
// the browser allows it; otherwise select the whole field for manual copying.
document.querySelectorAll("[data-copy-url]").forEach((button) => {
    const field = document.getElementById(button.dataset.copyUrl);
    const status = button.closest(".attachment-details")?.querySelector(".attachment-copy-result");
    if (!field || !status) return;
    button.hidden = false;
    button.addEventListener("click", async () => {
        try {
            if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
            await navigator.clipboard.writeText(field.value);
            status.textContent = "URL copiato.";
        } catch {
            field.focus();
            field.select();
            status.textContent = "URL selezionato. Copialo con Ctrl+C.";
        }
    });
});

// Keep the selected file on the ordinary page when JavaScript is available.
// The HTML conflict response also supports explicit confirmation without JS.
(() => {
    const form = document.getElementById("attachment-upload-form");
    if (!form || form.querySelector('[name="confirmation"]')) return;
    if (typeof readAttachmentJson !== "function") return;
    const file = document.getElementById("attachment-file");
    const submit = document.getElementById("attachment-submit");
    const panel = document.getElementById("attachment-replacement");
    const cancel = document.getElementById("attachment-replacement-cancel");
    const status = document.getElementById("attachment-upload-status");
    let pending = null, busy = false;

    function clear() {
        pending = null;
        panel.hidden = true;
        submit.textContent = "Carica";
    }
    file.addEventListener("change", () => { clear(); status.textContent = ""; });
    cancel.addEventListener("click", event => {
        event.preventDefault();
        if (!busy) { clear(); status.textContent = "Sostituzione annullata."; file.focus(); }
    });
    form.addEventListener("submit", async event => {
        event.preventDefault();
        if (busy) return;
        const selected = file.files[0];
        if (!selected) return;
        if (pending && pending.selected !== selected) clear();
        const body = new FormData();
        body.append("csrf", form.elements.csrf.value);
        if (pending) body.append("confirmation", pending.token);
        body.append("file", selected);
        clear();
        busy = true;
        file.disabled = submit.disabled = true;
        status.textContent = "Caricamento in corso…";
        try {
            const response = await fetch(form.action + "?format=json", {
                method: "POST", body, signal: AbortSignal.timeout(120000)
            });
            const data = await readAttachmentJson(response);
            window.location.assign(form.action + (data.replaced ? "?replaced=1" : "?uploaded=1"));
        } catch (error) {
            if (error.replacement && error.replacement.file_name === selected.name) {
                try {
                    showAttachmentReplacement(panel, error.replacement);
                    pending = { selected, token: error.replacement.token };
                    submit.textContent = "Sostituisci";
                } catch (invalid) {
                    status.textContent = invalid.message;
                    return;
                }
                status.textContent = error.message;
            } else {
                status.textContent = error.message + " Controlla l'elenco prima di riprovare.";
            }
        } finally {
            busy = false;
            file.disabled = submit.disabled = false;
        }
    });
})();
