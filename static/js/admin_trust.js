// Select only eligible accounts on the currently displayed page.
// Individual checkboxes and form submission also work without JavaScript.
(() => {
    const form = document.getElementById("admin-trust-form");
    const all = document.getElementById("admin-trust-all");
    if (!form || !all) return;
    const accounts = Array.from(form.querySelectorAll('input[name="selected"]'));
    if (!accounts.length) return;

    const refresh = () => {
        const count = accounts.filter(account => account.checked).length;
        all.checked = count === accounts.length;
        all.indeterminate = count > 0 && count < accounts.length;
    };
    all.addEventListener("change", () => {
        for (const account of accounts) account.checked = all.checked;
        refresh();
    });
    for (const account of accounts) account.addEventListener("change", refresh);
    document.getElementById("admin-trust-all-label").hidden = false;
    document.getElementById("admin-trust-select-label").hidden = true;
    form.addEventListener("submit", event => {
        if (!accounts.some(account => account.checked)) {
            event.preventDefault();
            accounts[0].focus();
        }
    });
    window.addEventListener("pageshow", refresh);
    refresh();
})();
