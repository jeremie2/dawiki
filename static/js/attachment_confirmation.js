// Server-provided snapshot; use only DOM text nodes, never HTML from paths.
function showAttachmentReplacement(panel, replacement) {
    if (!replacement || typeof replacement.file_name !== "string" ||
        typeof replacement.token !== "string" || !/^[a-f0-9]{64}$/.test(replacement.token) ||
        !Array.isArray(replacement.used_by)) {
        throw new Error("Conferma di sostituzione non valida.");
    }
    panel.querySelector("[data-replacement-name]").textContent = replacement.file_name;
    panel.querySelector("[data-replacement-usage]").textContent = replacement.used_by.length
        ? "Pagine interessate:" : "Nessun riferimento locale rilevato.";
    const list = panel.querySelector("[data-replacement-pages]");
    list.replaceChildren();
    for (const usage of replacement.used_by) {
        const item = document.createElement("li");
        const link = document.createElement("a");
        // Server URLs are canonical local page paths; keep the editor draft
        // open if the author follows one of the links.
        link.href = usage.url;
        link.target = "_blank";
        link.rel = "noopener";
        link.textContent = usage.path + (usage.this_page ? " (questa pagina)" : "");
        item.append(link);
        list.append(item);
    }
    panel.hidden = false;
}

async function readAttachmentJson(response) {
    const type = response.headers.get("content-type") || "";
    if (!type.includes("application/json")) {
        throw new Error(response.status === 401
            ? "Sessione scaduta. Accedi nuovamente."
            : "Risposta inattesa dal server (HTTP " + response.status + ").");
    }
    const data = await response.json();
    if (!response.ok) {
        const error = new Error(data.message || "Errore HTTP " + response.status);
        if (response.status === 409 && data.code === "replacement_required") {
            error.replacement = data.replacement;
        }
        throw error;
    }
    return data;
}
