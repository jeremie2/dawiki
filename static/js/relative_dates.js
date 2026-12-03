// SQLite CURRENT_TIMESTAMP is UTC, without an explicit time-zone suffix.
(() => {
    const relative = new Intl.RelativeTimeFormat('it', { numeric: 'always' });
    const exact = new Intl.DateTimeFormat('it-IT', {
        dateStyle: 'long', timeStyle: 'long'
    });
    const calendar = new Intl.DateTimeFormat('it-IT', { dateStyle: 'medium' });

    function updateDates() {
        const now = Date.now();
        for (const element of document.querySelectorAll('time[data-relative-date]')) {
            const date = new Date(element.dateTime);
            if (!Number.isFinite(date.getTime())) continue;
            const seconds = Math.floor((now - date.getTime()) / 1000);
            element.title = exact.format(date);
            if (seconds < -5 || seconds >= 30 * 86400) {
                element.textContent = calendar.format(date);
            } else if (seconds < 60) {
                element.textContent = 'Pochi istanti fa';
            } else if (seconds < 3600) {
                element.textContent = relative.format(-Math.floor(seconds / 60), 'minute');
            } else if (seconds < 86400) {
                element.textContent = relative.format(-Math.floor(seconds / 3600), 'hour');
            } else {
                element.textContent = relative.format(-Math.floor(seconds / 86400), 'day');
            }
        }
    }

    updateDates();
    if (document.querySelector('time[data-relative-date]')) {
        setInterval(updateDates, 30000);
    }
})();
