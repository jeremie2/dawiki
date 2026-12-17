// Temporary lease for an existing page; new-page creation needs no lease.
const editLease = (() => {
    const form = document.getElementById("page-editor-form");
    if (form.dataset.mode !== "edit") return null;

    const status = document.getElementById("edit-lock-status");
    const countdown = document.getElementById("edit-lock-countdown");
    const retry = document.getElementById("btn-edit-lock-retry");
    const save = document.getElementById("btn-save");
    const cancel = document.getElementById("btn-cancel");
    const markdown = document.getElementById("markdown-input");
    const comment = document.getElementById("revision-comment");
    const customTitle = document.getElementById("page-custom-title");
    const formatButtons = form.querySelectorAll(".push button");
    const identity = {
        page_id: Number(form.dataset.pageId),
        base_revision: Number(form.dataset.baseRevision),
        csrf: form.dataset.csrf
    };

    const HEARTBEAT_MS = 30_000;
    const WARNING_MS = 60_000;
    const RECENT_ACTIVITY_MS = 60_000;
    let token = null;
    let lastToken = null;
    let wallDeadline = 0;
    let monotonicDeadline = 0;
    let pending = false;
    let saving = false;
    let closed = false;
    let message = "Acquisizione del blocco di modifica…";
    let networkWarning = "";
    let activityVersion = 0;
    let confirmedActivity = 0;
    let lastActivity = 0;

    function remaining() {
        // A monotonic clock resists wall-clock jumps; wall time also covers sleep.
        return Math.max(0, Math.min(wallDeadline - Date.now(),
                                    monotonicDeadline - performance.now()));
    }

    function setDeadline(data, startedWall, startedMono) {
        if (!Number.isFinite(data.duration_seconds) || data.duration_seconds <= 0) {
            throw new Error("Invalid lease duration");
        }
        // Start at request time, not response time, and allow for SQLite's
        // one-second timestamp precision. The server remains authoritative.
        const lifetime = Math.max(0, data.duration_seconds * 1000 - 1000);
        wallDeadline = startedWall + lifetime;
        monotonicDeadline = startedMono + lifetime;
    }

    function showMessage(text) {
        if (status.textContent !== text) status.textContent = text;
    }

    function render() {
        if (token && !saving && remaining() <= 0) {
            token = null;
            message = "Blocco scaduto. Il testo e i metadati sono ancora qui: prova a riacquisirlo.";
            networkWarning = "";
        }

        const active = Boolean(token) && !closed && remaining() > 0;
        const remainingMs = active ? remaining() : 0;
        const warning = active && remainingMs <= WARNING_MS;
        const editable = active && !saving;

        save.disabled = !active || pending || saving || closed;
        cancel.disabled = pending || saving || closed;
        markdown.readOnly = !editable;
        comment.readOnly = !editable;
        customTitle.readOnly = !editable;
        formatButtons.forEach(button => button.disabled = !editable);
        guideMetadata.setEditable(editable);

        countdown.hidden = !active;
        if (active) {
            const seconds = Math.ceil(remainingMs / 1000);
            const time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
            countdown.textContent = time;
        }
        status.parentElement.classList.toggle("lock-warning", warning);
        retry.hidden = closed || saving || pending || (active && !warning && !networkWarning);
        retry.disabled = pending || saving || closed;
        retry.textContent = active ? "Rinnova blocco" : "Riacquisisci blocco";

        if (saving || closed || pending || !active) {
            showMessage(message);
        } else if (networkWarning) {
            showMessage(networkWarning);
        } else if (warning) {
            showMessage("Il blocco sta per scadere. Continua a lavorare o rinnovalo.");
        } else {
            showMessage("Blocco di modifica attivo.");
        }
    }

    async function post(url, payload) {
        const controller = new AbortController();
        const timeout = setTimeout(() => controller.abort(), 10_000);
        try {
            const response = await fetch(url, {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(payload),
                signal: controller.signal
            });
            // Read the body before clearing the timeout, too.
            const contentType = response.headers.get("content-type") || "";
            const data = contentType.includes("application/json") ? await response.json() : null;
            const text = contentType.includes("text/plain") ? await response.text() : "";
            return { ok: response.ok, status: response.status, data, text };
        } finally {
            clearTimeout(timeout);
        }
    }

    function noteActivity() {
        if (document.visibilityState !== "visible" || saving || closed) return;
        activityVersion += 1;
        lastActivity = Date.now();
    }

    function acquireErrorMessage(response) {
        const data = response.data;
        if (response.status === 409 && data?.code === "lock_held"
            && typeof data.nickname === "string" && typeof data.expires_at === "string") {
            const date = new Date(data.expires_at);
            if (Number.isFinite(date.getTime())) {
                // No fixed time zone: use the device's local time (including DST).
                const formatted = new Intl.DateTimeFormat("it-IT", {
                    day: "2-digit", month: "2-digit", year: "numeric",
                    hour: "2-digit", minute: "2-digit", second: "2-digit",
                    hourCycle: "h23"
                }).format(date);
                return `Pagina in modifica da ${data.nickname}. Scadenza del blocco: ${formatted} (ora locale). Riprova più tardi.`;
            }
            if (typeof data.message === "string") return data.message;
        }
        return response.text || "Impossibile acquisire il blocco. Riprova più tardi.";
    }

    async function acquire() {
        if (pending || saving || closed || token) return;
        pending = true;
        message = "Acquisizione del blocco di modifica…";
        render();
        const startedWall = Date.now();
        const startedMono = performance.now();
        const activityAtStart = activityVersion;
        try {
            const response = await post("/~blocco/acquisisci", identity);
            if (!response.ok) {
                message = acquireErrorMessage(response);
                return;
            }
            const data = response.data;
            if (!data?.token || data.base_revision !== identity.base_revision) {
                throw new Error("Invalid lease response");
            }
            setDeadline(data, startedWall, startedMono);
            token = data.token;
            lastToken = token;
            confirmedActivity = activityAtStart;
            networkWarning = "";
        } catch {
            message = "Impossibile contattare il server per acquisire il blocco. Riprova.";
        } finally {
            pending = false;
            render();
        }
    }

    async function renew() {
        if (pending || saving || closed || !token || remaining() <= 0) return;
        pending = true;
        message = "Rinnovo del blocco di modifica…";
        const startedWall = Date.now();
        const startedMono = performance.now();
        const activityAtStart = activityVersion;
        const renewedToken = token;
        render();
        try {
            const response = await post("/~blocco/rinnova", { ...identity, token: renewedToken });
            if (!response.ok) {
                if ([401, 403, 409].includes(response.status)) {
                    token = null;
                    message = response.text || "Blocco non più valido. Prova a riacquisirlo.";
                    networkWarning = "";
                } else {
                    networkWarning = "Rinnovo non riuscito. Riprova prima della scadenza.";
                    message = networkWarning;
                }
                return;
            }
            setDeadline(response.data || {}, startedWall, startedMono);
            token = renewedToken;
            confirmedActivity = activityAtStart;
            networkWarning = "";
        } catch {
            networkWarning = "Connessione non disponibile. Riprova prima della scadenza.";
            message = networkWarning;
        } finally {
            pending = false;
            render();
        }
    }

    function heartbeat() {
        render();
        if (closed || saving || pending || !token) return;
        if (document.visibilityState === "visible" &&
            activityVersion > confirmedActivity &&
            Date.now() - lastActivity <= RECENT_ACTIVITY_MS) {
            renew();
        }
    }

    function stop() {
        closed = true;
        token = null;
        clearInterval(ticker);
        clearInterval(heartbeatTimer);
    }

    const lease = {
        credentials() {
            return { ...identity, token };
        },
        beginSave() {
            render();
            if (!token || pending || saving || closed || remaining() <= 0) return false;
            saving = true;
            message = "Salvataggio in corso…";
            render();
            return true;
        },
        finishSave(success) {
            saving = false;
            if (success) {
                stop();
                message = "Pagina salvata.";
            }
            render();
        },
        invalidate(text) {
            token = null;
            networkWarning = "";
            message = text;
            render();
        },
        async release() {
            const releasedToken = lastToken;
            stop();
            message = "Rilascio del blocco…";
            render();
            if (!releasedToken) return;
            try {
                const response = await post("/~blocco/rilascia", { ...identity, token: releasedToken });
                if (!response.ok) throw new Error("Release failed");
            } catch {
                alert("Non è stato possibile liberare il blocco. Scadrà automaticamente.");
            }
        }
    };

    // Only deliberate editor interactions count, not an idle open tab.
    for (const event of ["input", "change", "keydown", "pointerdown", "wheel"]) {
        form.addEventListener(event, noteActivity);
    }

    retry.addEventListener("click", () => {
        render();
        if (token) renew();
        else acquire();
    });
    document.addEventListener("visibilitychange", render);
    window.addEventListener("pageshow", render);
    const ticker = setInterval(render, 1000);
    const heartbeatTimer = setInterval(heartbeat, HEARTBEAT_MS);

    if (document.prerendering) {
        document.addEventListener("prerenderingchange", acquire, { once: true });
    } else {
        acquire();
    }
    return lease;
})();
