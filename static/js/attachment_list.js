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
