(function () {
  "use strict";

  const badgeEl = document.getElementById("badge");
  const labelEl = document.getElementById("badge-label");
  const timerEl = document.getElementById("badge-timer");

  const KIND_CLASSES = [
    "badge--idle",
    "badge--preparing",
    "badge--recording",
    "badge--transcribing",
    "badge--outputting",
    "badge--error",
  ];

  function renderBadge(vm) {
    if (!vm || !badgeEl || !labelEl || !timerEl) {
      return;
    }
    const kind = typeof vm.kind === "string" ? vm.kind : "idle";
    for (const cls of KIND_CLASSES) {
      badgeEl.classList.remove(cls);
    }
    badgeEl.classList.add("badge--" + kind);
    // Must match BadgeSize::for_state in badge.rs, which resizes the window.
    badgeEl.classList.toggle("badge--compact", kind === "idle");
    badgeEl.classList.toggle("badge--narrow", kind === "recording");
    badgeEl.dataset.state = kind;
    labelEl.textContent = typeof vm.label === "string" ? vm.label : "待機";

    if (kind === "recording" && typeof vm.elapsed_secs === "number") {
      timerEl.textContent = String(vm.elapsed_secs) + "s";
      timerEl.hidden = false;
    } else {
      timerEl.textContent = "";
      timerEl.hidden = true;
    }

    if (kind === "error" && typeof vm.detail === "string" && vm.detail.length > 0) {
      badgeEl.title = vm.detail;
    } else if (kind === "idle" || kind === "recording") {
      badgeEl.title = "ju: " + labelEl.textContent;
    } else {
      badgeEl.title = "";
    }
  }

  const PRIMARY_BUTTON = 0;

  function wireDragging(tauri) {
    if (!badgeEl || !tauri.window) {
      return;
    }
    badgeEl.addEventListener("mousedown", function (event) {
      if (event.button !== PRIMARY_BUTTON) {
        return;
      }
      event.preventDefault();
      tauri.window.getCurrentWindow().startDragging().catch(function () {});
    });
  }

  async function init() {
    const tauri = window.__TAURI__;
    if (!tauri || !tauri.core || !tauri.event) {
      return;
    }
    wireDragging(tauri);

    try {
      const status = await tauri.core.invoke("get_status");
      if (status && status.badge) {
        renderBadge(status.badge);
      }
    } catch (_err) {
      renderBadge({ kind: "error", label: "エラー" });
    }

    await tauri.event.listen("ju:state-changed", function (event) {
      renderBadge(event.payload);
    });
  }

  document.addEventListener("DOMContentLoaded", init);
})();
