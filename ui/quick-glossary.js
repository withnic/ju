(function () {
  "use strict";

  const CHECK_DELAY_MS = 250;

  const state = {
    terms: [],
    modes: [],
    context: { initial_alias: "", source: "none", active_app: "", matched_mode: null },
    checkTimer: null,
    checkSeq: 0,
    submitting: false,
  };

  function getTauri() {
    return window.__TAURI__ || null;
  }

  async function invoke(cmd, args) {
    const tauri = getTauri();
    if (!tauri || !tauri.core) {
      throw new Error("Tauri API が利用できません");
    }
    return tauri.core.invoke(cmd, args);
  }

  function clearChildren(node) {
    while (node.firstChild) {
      node.removeChild(node.firstChild);
    }
  }

  function setFeedback(text, isError) {
    const el = document.getElementById("quick-feedback");
    if (!el) return;
    el.textContent = text || "";
    el.classList.toggle("is-error", Boolean(isError));
  }

  function getSelectedScopeKind() {
    const checked = document.querySelector('input[name="quick-scope"]:checked');
    return checked ? checked.value : "global";
  }

  function setSelectedScopeKind(kind) {
    const radio = document.querySelector('input[name="quick-scope"][value="' + kind + '"]');
    if (radio) radio.checked = true;
    syncModesPanel();
  }

  function getCheckedModes() {
    const list = [];
    document.querySelectorAll('#quick-modes-list input[type="checkbox"]:checked').forEach(function (el) {
      list.push(el.value);
    });
    return list;
  }

  function syncModesPanel() {
    const panel = document.getElementById("quick-modes-panel");
    const kind = getSelectedScopeKind();
    if (panel) panel.hidden = kind !== "modes";
  }

  function formatSourceBadge(ctx) {
    const parts = [];
    if (ctx.source === "selection") {
      parts.push("選択範囲から取得");
    } else if (ctx.source === "clipboard") {
      parts.push("クリップボードから取得");
    } else {
      parts.push("手入力");
    }
    if (ctx.active_app) {
      parts.push(ctx.matched_mode ? ctx.active_app + " (" + ctx.matched_mode + ")" : ctx.active_app);
    }
    return parts.join(" · ");
  }

  function renderModes(modes, matchedMode) {
    const listEl = document.getElementById("quick-modes-list");
    const emptyEl = document.getElementById("quick-modes-empty");
    const modesRadio = document.querySelector('input[name="quick-scope"][value="modes"]');
    if (!listEl || !emptyEl) return;
    clearChildren(listEl);

    if (!modes || modes.length === 0) {
      emptyEl.hidden = false;
      if (modesRadio) modesRadio.disabled = true;
      return;
    }
    emptyEl.hidden = true;
    if (modesRadio) modesRadio.disabled = false;

    modes.forEach(function (m) {
      const isCurrent = Boolean(matchedMode && m.name === matchedMode);
      const label = document.createElement("label");
      label.className = isCurrent ? "mode-check is-current" : "mode-check";
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.value = m.name;
      cb.checked = isCurrent;
      const nameSpan = document.createElement("span");
      nameSpan.textContent = m.name;
      label.appendChild(cb);
      label.appendChild(nameSpan);
      if (isCurrent) {
        const tag = document.createElement("span");
        tag.className = "mode-current-tag";
        tag.textContent = "現在のアプリ";
        label.appendChild(tag);
      }
      listEl.appendChild(label);
    });
  }

  function updateExistingHint() {
    const hintEl = document.getElementById("quick-existing-hint");
    const termEl = document.getElementById("quick-term");
    if (!hintEl || !termEl) return;
    const term = termEl.value.trim();
    const exists = Boolean(term && state.terms.some(function (t) { return t.term === term; }));
    hintEl.textContent = exists ? "既存の語に別名を足します" : "";
    hintEl.hidden = !exists;
  }

  function renderWarnings(warnings) {
    const el = document.getElementById("quick-warnings");
    if (!el) return;
    clearChildren(el);
    (warnings || []).forEach(function (text) {
      const li = document.createElement("li");
      li.textContent = text;
      el.appendChild(li);
    });
  }

  async function checkAliases() {
    const alias = document.getElementById("quick-alias").value.trim();
    const term = document.getElementById("quick-term").value.trim();
    const seq = ++state.checkSeq;
    if (!alias) {
      renderWarnings([]);
      return;
    }
    let warnings = [];
    try {
      warnings = await invoke("check_glossary_aliases", { term: term, aliases: [alias] });
    } catch (_err) {
      warnings = [];
    }
    if (seq === state.checkSeq) {
      renderWarnings(warnings);
    }
  }

  function scheduleCheck() {
    updateExistingHint();
    if (state.checkTimer) clearTimeout(state.checkTimer);
    state.checkTimer = setTimeout(function () {
      state.checkTimer = null;
      void checkAliases();
    }, CHECK_DELAY_MS);
  }

  async function hideWindow() {
    const tauri = getTauri();
    if (!tauri || !tauri.window) return;
    try {
      await tauri.window.getCurrentWindow().hide();
    } catch (_err) {
      // ignore hide errors
    }
  }

  async function applyContext(ctx) {
    state.context = ctx || { initial_alias: "", source: "none", active_app: "", matched_mode: null };
    try {
      const [terms, modes] = await Promise.all([
        invoke("list_glossary_terms"),
        invoke("list_glossary_modes"),
      ]);
      state.terms = terms || [];
      state.modes = modes || [];
    } catch (err) {
      setFeedback("辞書の読込失敗: " + String(err), true);
    }

    const badge = document.getElementById("quick-source-badge");
    if (badge) {
      badge.textContent = formatSourceBadge(state.context);
      badge.title = badge.textContent;
    }
    const aliasEl = document.getElementById("quick-alias");
    const termEl = document.getElementById("quick-term");
    const noteEl = document.getElementById("quick-note");
    aliasEl.value = state.context.initial_alias || "";
    termEl.value = "";
    noteEl.value = "";
    setFeedback("", false);
    renderWarnings([]);
    updateExistingHint();
    renderModes(state.modes, state.context.matched_mode);
    setSelectedScopeKind("global");

    if (aliasEl.value.trim()) {
      termEl.focus();
      void checkAliases();
    } else {
      aliasEl.focus();
    }
  }

  async function handleSubmit(event) {
    if (event) event.preventDefault();
    if (state.submitting) return;
    const alias = document.getElementById("quick-alias").value.trim();
    const term = document.getElementById("quick-term").value.trim();
    const note = document.getElementById("quick-note").value.trim();
    const kind = getSelectedScopeKind();

    if (!alias || !term) {
      setFeedback("誤認識（別名）と正しい表記を入力してください", true);
      return;
    }

    let scope;
    if (kind === "modes") {
      const modes = getCheckedModes();
      if (modes.length === 0) {
        setFeedback("適用するモードを 1 つ以上選んでください", true);
        return;
      }
      scope = { kind: "modes", modes: modes };
    } else if (kind === "context_only") {
      scope = { kind: "context_only" };
    } else {
      scope = { kind: "global" };
    }

    const submitBtn = document.getElementById("quick-submit-btn");
    state.submitting = true;
    if (submitBtn) submitBtn.disabled = true;
    try {
      await invoke("add_glossary_term", {
        term: term,
        aliases: [alias],
        contextOnly: kind === "context_only",
        note: note,
        scope: scope,
      });
      await hideWindow();
    } catch (err) {
      setFeedback("登録失敗: " + String(err), true);
    } finally {
      state.submitting = false;
      if (submitBtn) submitBtn.disabled = false;
    }
  }

  function wireEvents() {
    document.getElementById("quick-form").addEventListener("submit", handleSubmit);
    document.getElementById("quick-cancel-btn").addEventListener("click", function () {
      void hideWindow();
    });
    document.getElementById("quick-alias").addEventListener("input", scheduleCheck);
    document.getElementById("quick-term").addEventListener("input", scheduleCheck);
    document.querySelectorAll('input[name="quick-scope"]').forEach(function (radio) {
      radio.addEventListener("change", syncModesPanel);
    });
    window.addEventListener("keydown", function (event) {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape") {
        event.preventDefault();
        void hideWindow();
      }
    });
  }

  async function init() {
    wireEvents();
    const tauri = getTauri();
    if (!tauri || !tauri.core || !tauri.event) {
      setFeedback("Tauri ランタイム外で表示しています", true);
      return;
    }
    try {
      const ctx = await invoke("get_quick_register_context");
      await applyContext(ctx);
    } catch (err) {
      setFeedback("初期化失敗: " + String(err), true);
    }
    await tauri.event.listen("ju:quick-glossary-open", function (event) {
      void applyContext(event.payload);
    });
  }

  document.addEventListener("DOMContentLoaded", init);
})();
