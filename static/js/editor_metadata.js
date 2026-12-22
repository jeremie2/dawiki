// The server provides the support groups. The editor only tracks selections;
// validation and canonicalization of editorial values remain server-side.
const guideMetadata = (() => {
    const panel = document.getElementById("guide-metadata");
    const versions = Array.from(panel.querySelectorAll("input[data-release-support]"));
    const categories = Array.from(panel.querySelectorAll('input[name="category_ids"]'));
    const categorySummary = document.getElementById("metadata-category-summary");
    const forum = document.getElementById("metadata-forum-url");
    const previousCount = document.getElementById("metadata-previous-count");
    const summary = document.getElementById("metadata-selection-summary");

    function read() {
        return {
            versions: versions.filter(option => option.checked).map(option => option.value),
            forum_url: forum.value,
            category_ids: categories.filter(option => option.checked).map(option => Number(option.value))
        };
    }

    const initial = JSON.stringify(read());

    function refreshSummary() {
        const selected = versions.filter(option => option.checked);
        const previous = selected.filter(option => option.dataset.releaseSupport === "previous").length;
        const countLabel = count => `${count} ${count === 1 ? "selezionata" : "selezionate"}`;
        previousCount.textContent = `(${countLabel(previous)})`;

        if (selected.length === 0) {
            summary.textContent = "Nessuna versione indicata.";
        } else if (previous === selected.length) {
            summary.textContent = `${countLabel(selected.length)} · Solo versioni fuori dal supporto standard.`;
        } else if (previous > 0) {
            summary.textContent = `${countLabel(selected.length)} · Include versioni precedenti.`;
        } else {
            summary.textContent = `${countLabel(selected.length)} · Tutte in supporto standard.`;
        }
    }

    function refreshCategorySummary() {
        const count = categories.filter(option => option.checked).length;
        categorySummary.textContent = count
            ? `${count} ${count === 1 ? "categoria selezionata" : "categorie selezionate"}.`
            : "Si consiglia di assegnare almeno una categoria alla pagina.";
    }

    versions.forEach(option => option.addEventListener("change", refreshSummary));
    categories.forEach(option => option.addEventListener("change", refreshCategorySummary));
    refreshSummary();
    refreshCategorySummary();

    return {
        read,
        hasChanges() {
            return JSON.stringify(read()) !== initial;
        },
        setEditable(editable) {
            versions.forEach(option => option.disabled = !editable);
            categories.forEach(option => option.disabled = !editable);
            // Keep the URL selectable and copyable even after a lease expires.
            forum.readOnly = !editable;
        },
        reportValidity() {
            // Native URL syntax feedback; the backend checks the exact host,
            // scheme, topic parameters, catalog and all authorization rules.
            return forum.reportValidity();
        }
    };
})();
