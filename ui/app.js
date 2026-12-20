(function () {
  "use strict";

  const DEFAULT_HOTKEY = "Alt+Space";
  const DEFAULT_MIN_DURATION_MS = 250;
  const DEFAULT_SILENCE_RMS_THRESHOLD = 0.01;
  const DEFAULT_CLIPBOARD_RESTORE_DELAY_MS = 150;
  const DEFAULT_TRANSLATION_TARGET_LANG = "en";
  const PRESET_TARGET_LANGS = ["en", "ko", "zh-hans", "zh-hant"];
  const LANGUAGE_OUTPUT_VALUES = ["japanese_only", "english_translation_only", "bilingual_ja_en"];
  const DEFAULT_BADGE_POSITION = "bottom_right";
  const BADGE_POSITION_VALUES = [
    "bottom_right",
    "bottom_center",
    "bottom_left",
    "top_right",
    "top_center",
    "top_left",
  ];
  const TAB_NAMES = ["input-audio", "models-translation", "glossary-output", "modes", "history", "training", "diagnostics"];

  const DRAGGED_BADGE_POSITION = "dragged";

  function normalizeBadgePosition(value) {
    return BADGE_POSITION_VALUES.indexOf(value) >= 0 ? value : DEFAULT_BADGE_POSITION;
  }

  function renderBadgePositionSelect(cfg) {
    document.getElementById("badge-position-select").value = cfg.badge_drag_position
      ? DRAGGED_BADGE_POSITION
      : normalizeBadgePosition(cfg.badge_position);
  }

  function syncTranslationSectionVisibility() {
    const langSelect = document.getElementById("output-language-select");
    const panel = document.getElementById("translation-settings-panel");
    const customField = document.getElementById("translation-target-lang-field");
    const runningBanner = document.getElementById("translation-running-banner");
    if (!langSelect) return;

    const selected = langSelect.value || "ja";
    const needsTranslation = selected !== "ja";
    if (panel) panel.hidden = !needsTranslation;
    if (customField) customField.hidden = selected !== "custom";
    if (runningBanner) {
      runningBanner.hidden = !(!needsTranslation && state.translationModelLoaded);
    }
  }

  function findPresetTargetLang(lang) {
    const lower = (lang || "").trim().toLowerCase();
    for (let i = 0; i < PRESET_TARGET_LANGS.length; i += 1) {
      if (PRESET_TARGET_LANGS[i] === lower) {
        return PRESET_TARGET_LANGS[i];
      }
    }
    return null;
  }

  function setTargetLangInputs(targetLang) {
    const langSelect = document.getElementById("output-language-select");
    const targetInput = document.getElementById("translation-target-lang");
    const raw = (targetLang || "").trim() || DEFAULT_TRANSLATION_TARGET_LANG;
    const preset = findPresetTargetLang(raw);
    const normalized = preset || raw;
    if (targetInput) {
      targetInput.value = normalized;
    }
    if (langSelect) {
      langSelect.value = preset ? preset : "custom";
    }
  }

  function getLanguageOutputModeFromUi() {
    const langSelect = document.getElementById("output-language-select");
    const bilingualCheck = document.getElementById("bilingual-output-checkbox");
    if (!langSelect || langSelect.value === "ja") {
      return "japanese_only";
    }
    return bilingualCheck && bilingualCheck.checked
      ? "bilingual_ja_en"
      : "english_translation_only";
  }

  function getTargetLangFromUi() {
    const langSelect = document.getElementById("output-language-select");
    const targetInput = document.getElementById("translation-target-lang");
    if (!langSelect || langSelect.value === "ja") {
      const stored = state.config && state.config.translation_target_lang;
      return (stored || "").trim() || DEFAULT_TRANSLATION_TARGET_LANG;
    }
    if (langSelect.value === "custom") {
      return (targetInput && targetInput.value.trim()) || DEFAULT_TRANSLATION_TARGET_LANG;
    }
    return langSelect.value;
  }

  function setDefaultLanguageOutputDisplay(mode) {
    if (LANGUAGE_OUTPUT_VALUES.indexOf(mode) < 0) return;
    const langSelect = document.getElementById("output-language-select");
    const bilingualCheck = document.getElementById("bilingual-output-checkbox");
    if (mode === "japanese_only") {
      if (langSelect) langSelect.value = "ja";
      if (bilingualCheck) bilingualCheck.checked = false;
    } else {
      if (langSelect && langSelect.value === "ja") {
        const storedLang =
          (state.config && state.config.translation_target_lang) ||
          DEFAULT_TRANSLATION_TARGET_LANG;
        setTargetLangInputs(storedLang);
      }
      if (bilingualCheck) {
        bilingualCheck.checked = mode === "bilingual_ja_en";
      }
    }
    if (state.config) {
      state.config.default_language_output = mode;
    }
    syncTranslationSectionVisibility();
  }

  function parseNumberOrDefault(raw, fallback) {
    if (raw === null || raw === undefined) return fallback;
    const trimmed = String(raw).trim();
    if (trimmed === "") return fallback;
    const parsed = Number(trimmed);
    return Number.isFinite(parsed) ? parsed : fallback;
  }

  const state = {
    config: null,
    installedModels: {},
    availableModelPresets: new Set(["plamo", "llama_server"]),
    installingModel: false,
    devices: [],
    outputDevices: [],
    translationModelLoaded: false,
    isRecordingHotkey: false,
    recordingHotkeyTarget: "main",
    hotkeyBeforeRecord: DEFAULT_HOTKEY,
    pendingSingleModifier: null,
    autoSaveTimer: null,
    isSaving: false,
    autoSavePending: false,
    initialized: false,
    trainingLoadSeq: 0,
    trainingDrafts: { log: {}, stock: {} },
    playback: { button: null, seq: 0 },
    glossaryTerms: [],
    glossaryModes: [],
    glossaryCheckTimer: null,
    glossaryCheckSeq: 0,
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

  function setFeedback(text, isError) {
    const el = document.getElementById("save-feedback");
    if (!el) return;
    el.textContent = text;
    el.classList.toggle("feedback--error", Boolean(isError));
  }

  function clearChildren(node) {
    while (node.firstChild) {
      node.removeChild(node.firstChild);
    }
  }

  function splitLines(text) {
    return text
      .split(/\r?\n/)
      .map(function (line) {
        return line.trim();
      })
      .filter(function (line) {
        return line.length > 0;
      });
  }

  function setPlaybackStatus(text, isError) {
    const el = document.getElementById("training-playback-status");
    if (el) {
      el.textContent = text;
      el.classList.toggle("feedback--error", Boolean(isError));
    }
    setFeedback(text, isError);
  }

  function switchTab(tabName) {
    if (TAB_NAMES.indexOf(tabName) < 0) return;
    stopPlayback(true);
    document.querySelectorAll(".tab").forEach(function (btn) {
      btn.classList.toggle("is-active", btn.dataset.tab === tabName);
    });
    document.querySelectorAll(".tab-panel").forEach(function (panel) {
      panel.classList.toggle("is-active", panel.id === "tab-" + tabName);
    });
    if (tabName === "history") {
      void loadHistory();
    } else if (tabName === "training") {
      void loadTraining();
    } else if (tabName === "diagnostics") {
      void loadDiagnostics();
    } else if (tabName === "glossary-output" || tabName === "modes") {
      void loadGlossaryLists();
    }
  }

  function renderStatus(status) {
    if (!status) return;

    const pill = document.getElementById("status-pill");
    if (pill && status.badge) {
      const kind = status.badge.kind || "idle";
      pill.className = "pill pill--" + kind;
      if (kind === "recording" && typeof status.badge.elapsed_secs === "number") {
        pill.textContent = status.badge.label + " " + String(status.badge.elapsed_secs) + "s";
      } else {
        pill.textContent = status.badge.label || "待機";
      }
    }

    const buildVersion = document.getElementById("build-version");
    if (buildVersion && status.app_version) {
      const VARIANT_LABELS = {
        onnx: "ONNX (Kanaria)",
        cuda: "Whisper (CUDA)",
        whisper: "Whisper",
        metal: "Whisper (Metal)",
        "cuda+onnx": "Whisper (CUDA) + ONNX",
        "whisper+onnx": "Whisper + ONNX",
      };
      const label = VARIANT_LABELS[status.build_variant] || "";
      buildVersion.textContent = "v" + status.app_version +
        (label ? " · " + label : "") +
        " (" + (status.build_commit || "コミット不明") + ")";
      buildVersion.hidden = false;
    }

    const modelText = document.getElementById("model-status-text");
    if (modelText) {
      const whisperLoaded = Boolean(status.model_loaded);
      if (status.badge?.kind === "preparing") {
        modelText.textContent = "モデルと音声入力を準備中…";
      } else if (whisperLoaded) {
        const backend = status.model_backend ? String(status.model_backend).toUpperCase() : "UNKNOWN";
        modelText.textContent = "モデル状態: OK — 読込済み (" + backend + ")";
      } else {
        modelText.textContent = "モデル状態: 未読込（「参照…」で選択するか「モデル再読込」を押してください）";
      }
      modelText.classList.toggle("status-text--loaded", whisperLoaded && status.badge?.kind !== "preparing");
    }

    const loaded = Boolean(status.translation_model_loaded);
    state.translationModelLoaded = loaded;

    const translationText = document.getElementById("translation-model-status-text");
    if (translationText) {
      translationText.textContent = loaded
        ? "翻訳モデル状態: OK — 読込済み (llama-server 稼働中)"
        : "翻訳モデル状態: 未読込 (llama-server 停止中 —「参照…」で選択するか「翻訳モデル再読込」を押してください)";
      translationText.classList.toggle("status-text--loaded", loaded);
    }

    if (status.default_language_output) {
      setDefaultLanguageOutputDisplay(status.default_language_output);
    } else {
      syncTranslationSectionVisibility();
    }

    const alertBanner = document.getElementById("alert-banner");
    const alertTitle = document.getElementById("alert-title");
    const alertMessage = document.getElementById("alert-message");
    if (alertBanner && alertTitle && alertMessage) {
      if (status.last_error) {
        alertTitle.textContent = "エラー状態";
        alertMessage.textContent = status.last_error;
        alertBanner.hidden = false;
      } else {
        alertMessage.textContent = "";
        alertBanner.hidden = true;
      }
    }

    const accBanner = document.getElementById("accessibility-banner");
    const accMessage = document.getElementById("accessibility-message");
    if (accBanner && accMessage) {
      if (!status.accessibility_ok && status.accessibility_guidance) {
        accMessage.textContent = status.accessibility_guidance;
        accBanner.hidden = false;
      } else {
        accMessage.textContent = "";
        accBanner.hidden = true;
      }
    }
  }

  function renderDeviceSelect(selectId, defaultLabel, devices, selectedName) {
    const select = document.getElementById(selectId);
    if (!select) return;
    clearChildren(select);

    const defaultOpt = document.createElement("option");
    defaultOpt.value = "";
    defaultOpt.textContent = defaultLabel;
    select.appendChild(defaultOpt);

    (devices || []).forEach(function (dev) {
      const opt = document.createElement("option");
      opt.value = dev.name;
      opt.textContent = dev.is_default ? dev.name + " (既定)" : dev.name;
      select.appendChild(opt);
    });

    // Keep the saved device selectable while the list is still loading or the device is unplugged.
    if (selectedName && !(devices || []).some(function (dev) { return dev.name === selectedName; })) {
      const savedOpt = document.createElement("option");
      savedOpt.value = selectedName;
      savedOpt.textContent = selectedName;
      select.appendChild(savedOpt);
    }

    select.value = selectedName || "";
  }

  function renderDevices(devices, selectedName) {
    renderDeviceSelect("input-device-select", "システムの既定マイク", devices, selectedName);
  }

  function renderOutputDevices(devices, selectedName) {
    renderDeviceSelect(
      "training-output-device-select",
      "システムの既定出力",
      devices,
      selectedName
    );
  }

  function renderGlossarySummary(summary) {
    const summaryEl = document.getElementById("glossary-summary-text");
    const modesEl = document.getElementById("glossary-modes-list");
    if (!summaryEl || !modesEl || !summary) return;

    const pathLabel = summary.glossary_path && summary.glossary_path.trim() ? summary.glossary_path : "未指定";
    summaryEl.textContent =
      "辞書: " + pathLabel + " / 用語数: " + String(summary.term_count) + " / モード数: " + String(summary.modes.length);

    clearChildren(modesEl);
    summary.modes.forEach(function (m) {
      const li = document.createElement("li");
      li.className = "chip";
      li.textContent = m.mode_name + " (" + m.apps.join(", ") + ")";
      modesEl.appendChild(li);
    });
  }

  function createField(labelText, inputEl) {
    const label = document.createElement("label");
    label.className = "field";
    const span = document.createElement("span");
    span.textContent = labelText;
    label.appendChild(span);
    label.appendChild(inputEl);
    return label;
  }

  function createCheckbox(labelText, checked, onChange) {
    const label = document.createElement("label");
    label.className = "field checkbox-field";
    const input = document.createElement("input");
    input.type = "checkbox";
    input.checked = Boolean(checked);
    input.addEventListener("change", function () {
      onChange(input.checked);
    });
    const span = document.createElement("span");
    span.textContent = labelText;
    label.appendChild(input);
    label.appendChild(span);
    return label;
  }

  function createSelect(options, value, onChange) {
    const select = document.createElement("select");
    options.forEach(function (optInfo) {
      const opt = document.createElement("option");
      opt.value = optInfo.value;
      opt.textContent = optInfo.label;
      select.appendChild(opt);
    });
    select.value = value;
    select.addEventListener("change", function () {
      onChange(select.value);
    });
    return select;
  }

  function findGlossaryMode(name) {
    const trimmed = (name || "").trim();
    if (!trimmed) return null;
    for (let i = 0; i < state.glossaryModes.length; i += 1) {
      if (state.glossaryModes[i].name === trimmed) return state.glossaryModes[i];
    }
    return null;
  }

  function updateModeMatchStatus(el, modeName) {
    if (!el) return;
    const trimmed = (modeName || "").trim();
    if (!trimmed) {
      el.textContent = "モード名を入力すると辞書モードとの紐づき状態を表示します。";
      el.className = "mode-match-status";
      return;
    }
    const mode = findGlossaryMode(trimmed);
    if (!mode) {
      el.textContent = "⚠ 辞書の app_modes / hex_modes にモード「" + trimmed + "」が見つかりません（このルールは適用されません）。";
      el.className = "mode-match-status mode-match-status--warn";
      return;
    }
    const apps = mode.apps || [];
    if (apps.length === 0) {
      el.textContent = "⚠ モード「" + trimmed + "」は辞書にありますが、対象アプリが未登録です。";
      el.className = "mode-match-status mode-match-status--warn";
      return;
    }
    const unmatchedCount = apps.filter(function (a) { return a.maybe_unmatched; }).length;
    const names = apps.map(function (a) {
      return a.maybe_unmatched ? a.name + "（※）" : a.name;
    }).join(", ");
    if (unmatchedCount === apps.length) {
      el.textContent = "⚠ 対象アプリがすべて実行ファイル名 (.exe) 以外です（Windows では一致しない可能性があります）: " + names;
      el.className = "mode-match-status mode-match-status--warn";
    } else if (unmatchedCount > 0) {
      el.textContent = "辞書モード一致 · 対象アプリ: " + names + "（一部 ※ は Windows で一致しない可能性があります）";
      el.className = "mode-match-status";
    } else {
      el.textContent = "辞書モード一致 · 対象アプリ: " + names;
      el.className = "mode-match-status";
    }
  }

  function renderModeBehaviors() {
    const container = document.getElementById("mode-behaviors-list");
    if (!container || !state.config) return;
    clearChildren(container);

    const behaviors = state.config.mode_behaviors || [];
    if (behaviors.length === 0) {
      const empty = document.createElement("p");
      empty.className = "hint";
      empty.textContent = "モード別ルールは未登録です。「+ ルール追加」から追加できます。";
      container.appendChild(empty);
      return;
    }

    behaviors.forEach(function (mode, index) {
      const card = document.createElement("div");
      card.className = "subcard";

      const header = document.createElement("div");
      header.className = "subcard__header";
      const title = document.createElement("strong");
      title.textContent = mode.mode_name ? "モード: " + mode.mode_name : "新規モード #" + String(index + 1);
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn btn--danger";
      delBtn.textContent = "削除";
      delBtn.addEventListener("click", function () {
        state.config.mode_behaviors.splice(index, 1);
        renderModeBehaviors();
        scheduleAutoSave(0);
      });
      header.appendChild(title);
      header.appendChild(delBtn);
      card.appendChild(header);

      const matchStatusEl = document.createElement("p");
      updateModeMatchStatus(matchStatusEl, mode.mode_name);
      card.appendChild(matchStatusEl);

      const grid = document.createElement("div");
      grid.className = "form-grid two-col";

      const nameInput = document.createElement("input");
      nameInput.type = "text";
      nameInput.setAttribute("list", "glossary-mode-names");
      nameInput.value = mode.mode_name || "";
      nameInput.addEventListener("input", function () {
        mode.mode_name = nameInput.value;
        title.textContent = mode.mode_name ? "モード: " + mode.mode_name : "新規モード #" + String(index + 1);
        updateModeMatchStatus(matchStatusEl, mode.mode_name);
        scheduleAutoSave(400);
      });
      nameInput.addEventListener("change", function () {
        scheduleAutoSave(0);
      });
      grid.appendChild(createField("モード名 (mode_name)", nameInput));

      const promptInput = document.createElement("input");
      promptInput.type = "text";
      promptInput.value = mode.initial_prompt || "";
      promptInput.addEventListener("input", function () {
        mode.initial_prompt = promptInput.value.trim() ? promptInput.value : null;
        scheduleAutoSave(400);
      });
      promptInput.addEventListener("change", function () {
        scheduleAutoSave(0);
      });
      grid.appendChild(createField("初期プロンプト (initial_prompt)", promptInput));

      grid.appendChild(
        createField(
          "出力言語モード (language_output)",
          createSelect(
            [
              { value: "japanese_only", label: "日本語のみ (JapaneseOnly)" },
              { value: "english_translation_only", label: "英語翻訳のみ (EnglishTranslationOnly)" },
              { value: "bilingual_ja_en", label: "日英同時出力 (BilingualJaEn)" },
            ],
            mode.language_output || "japanese_only",
            function (val) {
              mode.language_output = val;
              scheduleAutoSave(0);
            }
          )
        )
      );

      const targetLangInput = document.createElement("input");
      targetLangInput.type = "text";
      targetLangInput.maxLength = 16;
      targetLangInput.placeholder = "空欄: 全体設定を継承";
      targetLangInput.value = mode.translation_target_lang || "";
      targetLangInput.addEventListener("input", function () {
        const trimmed = targetLangInput.value.trim();
        mode.translation_target_lang = trimmed ? trimmed : null;
        scheduleAutoSave(400);
      });
      targetLangInput.addEventListener("change", function () {
        scheduleAutoSave(0);
      });
      grid.appendChild(createField("翻訳ターゲット言語 (translation_target_lang・任意)", targetLangInput));

      const templateInput = document.createElement("textarea");
      templateInput.rows = 2;
      templateInput.value = mode.bilingual_template || "{ja}\n{en}";
      templateInput.addEventListener("input", function () {
        mode.bilingual_template = templateInput.value;
        scheduleAutoSave(400);
      });
      templateInput.addEventListener("change", function () {
        scheduleAutoSave(0);
      });
      grid.appendChild(createField("日英テンプレート (bilingual_template)", templateInput));

      grid.appendChild(
        createField(
          "貼り付けショートカット上書き",
          createSelect(
            [
              { value: "", label: "自動判定 (WSL/OS既定)" },
              { value: "ctrl_v", label: "Ctrl+V" },
              { value: "ctrl_shift_v", label: "Ctrl+Shift+V" },
              { value: "cmd_v", label: "Cmd+V" },
            ],
            mode.paste_shortcut_override || "",
            function (val) {
              mode.paste_shortcut_override = val ? val : null;
              scheduleAutoSave(0);
            }
          )
        )
      );

      grid.appendChild(
        createField(
          "出力先 (output_destination)",
          createSelect(
            [
              { value: "active_window_paste", label: "アクティブウィンドウペースト" },
              { value: "http_endpoint", label: "HTTP エンドポイント" },
              { value: "both", label: "両方" },
            ],
            mode.output_destination || "active_window_paste",
            function (val) {
              mode.output_destination = val;
              scheduleAutoSave(0);
            }
          )
        )
      );

      const endpointInput = document.createElement("input");
      endpointInput.type = "url";
      endpointInput.value = mode.endpoint_url || "";
      endpointInput.addEventListener("input", function () {
        mode.endpoint_url = endpointInput.value.trim() ? endpointInput.value.trim() : null;
        scheduleAutoSave(400);
      });
      endpointInput.addEventListener("change", function () {
        scheduleAutoSave(0);
      });
      grid.appendChild(createField("モード専用エンドポイント URL", endpointInput));

      card.appendChild(grid);

      const flags = document.createElement("div");
      flags.className = "row";
      flags.appendChild(
        createCheckbox("フィラー除去", mode.remove_fillers, function (checked) {
          mode.remove_fillers = checked;
          scheduleAutoSave(0);
        })
      );
      flags.appendChild(
        createCheckbox("末尾句点除去", mode.strip_trailing_period, function (checked) {
          mode.strip_trailing_period = checked;
          scheduleAutoSave(0);
        })
      );
      flags.appendChild(
        createCheckbox("このモードを無効化 (disabled)", mode.disabled, function (checked) {
          mode.disabled = checked;
          scheduleAutoSave(0);
        })
      );
      card.appendChild(flags);

      container.appendChild(card);
    });
  }

  function applyConfigToForm(cfg) {
    state.config = JSON.parse(JSON.stringify(cfg));
    renderDevices(state.devices, cfg.input_device_name || "");
    document.getElementById("pre-recording-enabled").checked = cfg.pre_recording_enabled;
    document.getElementById("pre-recording-seconds").value = String(cfg.pre_recording_seconds);
    renderOutputDevices(state.outputDevices, cfg.output_device_name || "");

    document.getElementById("startup-enabled").checked = Boolean(cfg.startup_enabled);
    renderBadgePositionSelect(cfg);
    document.getElementById("model-path").value = cfg.model_path || "";
    document.getElementById("whisper-device-select").value = cfg.whisper_device || "auto";
    document.getElementById("translation-model-path").value = cfg.translation_model_path || "";
    document.getElementById("llama-server-path").value = cfg.llama_server_path || "";
    renderInstallButtons();
    const targetLang = cfg.translation_target_lang || DEFAULT_TRANSLATION_TARGET_LANG;
    const outputMode = cfg.default_language_output || "japanese_only";
    document.getElementById("translation-target-lang").value = targetLang;
    if (outputMode === "japanese_only") {
      document.getElementById("output-language-select").value = "ja";
      document.getElementById("bilingual-output-checkbox").checked = false;
    } else {
      setTargetLangInputs(targetLang);
      document.getElementById("bilingual-output-checkbox").checked = outputMode === "bilingual_ja_en";
    }
    syncTranslationSectionVisibility();
    document.getElementById("glossary-path").value = cfg.glossary_path || "";
    document.getElementById("hotkey-input").value = cfg.hotkey || DEFAULT_HOTKEY;
    setQuickHotkeyInputs(
      typeof cfg.quick_register_hotkey === "string" ? cfg.quick_register_hotkey : ""
    );
    document.getElementById("trigger-mode-select").value = cfg.trigger_mode || "hold";
    document.getElementById("min-duration-ms").value = String(
      parseNumberOrDefault(cfg.min_duration_ms, DEFAULT_MIN_DURATION_MS)
    );
    document.getElementById("silence-rms-threshold").value = String(
      parseNumberOrDefault(cfg.silence_rms_threshold, DEFAULT_SILENCE_RMS_THRESHOLD)
    );
    document.getElementById("filler-words").value = (cfg.filler_words || []).join("\n");
    document.getElementById("restore-clipboard").checked = Boolean(cfg.restore_clipboard);
    document.getElementById("clipboard-restore-delay-ms").value = String(
      parseNumberOrDefault(cfg.clipboard_restore_delay_ms, DEFAULT_CLIPBOARD_RESTORE_DELAY_MS)
    );
    document.getElementById("wsl-processes").value = (cfg.wsl_terminal_processes || []).join("\n");
    document.getElementById("default-output-destination").value = cfg.default_output_destination || "active_window_paste";
    document.getElementById("default-endpoint-url").value = cfg.default_endpoint_url || "";
    document.getElementById("allow-external-endpoints").checked = Boolean(cfg.allow_external_endpoints);
    document.getElementById("training-keep-log").checked = isKeepLogOn(cfg);

    renderModeBehaviors();
  }

  function collectConfigFromForm(normalizeFields) {
    const shouldNormalize = normalizeFields !== false;
    const base = state.config ? JSON.parse(JSON.stringify(state.config)) : {};
    const selectedDevice = document.getElementById("input-device-select").value;
    const outputSelect = document.getElementById("training-output-device-select");
    const selectedOutputDevice = outputSelect ? outputSelect.value : "";
    const defaultEndpoint = document.getElementById("default-endpoint-url").value.trim();

    const hotkeyEl = document.getElementById("hotkey-input");
    const minDurationEl = document.getElementById("min-duration-ms");
    const silenceRmsEl = document.getElementById("silence-rms-threshold");
    const clipboardDelayEl = document.getElementById("clipboard-restore-delay-ms");

    const resolvedHotkey = hotkeyEl.value.trim() || DEFAULT_HOTKEY;
    const resolvedMinDuration = parseNumberOrDefault(minDurationEl.value, DEFAULT_MIN_DURATION_MS);
    const resolvedSilenceRms = parseNumberOrDefault(silenceRmsEl.value, DEFAULT_SILENCE_RMS_THRESHOLD);
    const resolvedClipboardDelay = parseNumberOrDefault(
      clipboardDelayEl.value,
      DEFAULT_CLIPBOARD_RESTORE_DELAY_MS
    );

    if (shouldNormalize) {
      hotkeyEl.value = resolvedHotkey;
      minDurationEl.value = String(resolvedMinDuration);
      silenceRmsEl.value = String(resolvedSilenceRms);
      clipboardDelayEl.value = String(resolvedClipboardDelay);
    }

    base.input_device_name = selectedDevice ? selectedDevice : null;
    base.pre_recording_enabled = document.getElementById("pre-recording-enabled").checked;
    base.pre_recording_seconds = parseNumberOrDefault(
      document.getElementById("pre-recording-seconds").value, 3
    );
    base.output_device_name = selectedOutputDevice ? selectedOutputDevice : null;
    base.startup_enabled = document.getElementById("startup-enabled").checked;
    const badgePositionValue = document.getElementById("badge-position-select").value;
    if (badgePositionValue === DRAGGED_BADGE_POSITION) {
      base.badge_position = normalizeBadgePosition(state.config ? state.config.badge_position : "");
      base.badge_drag_position = state.config ? state.config.badge_drag_position : null;
    } else {
      base.badge_position = normalizeBadgePosition(badgePositionValue);
      base.badge_drag_position = null;
    }
    base.model_path = document.getElementById("model-path").value.trim();
    base.whisper_device = document.getElementById("whisper-device-select").value;
    base.translation_model_path = document.getElementById("translation-model-path").value.trim();
    const llamaServerPath = document.getElementById("llama-server-path").value.trim();
    base.llama_server_path = llamaServerPath ? llamaServerPath : null;
    base.default_language_output = getLanguageOutputModeFromUi();
    const targetLangEl = document.getElementById("translation-target-lang");
    const resolvedTargetLang = getTargetLangFromUi();
    if (shouldNormalize) {
      targetLangEl.value = resolvedTargetLang;
    }
    base.translation_target_lang = resolvedTargetLang;
    base.glossary_path = document.getElementById("glossary-path").value.trim();
    base.hotkey = resolvedHotkey;
    const quickHotkeyEl =
      document.getElementById("quick-hotkey-input") ||
      document.getElementById("glossary-quick-hotkey-input");
    base.quick_register_hotkey = quickHotkeyEl ? quickHotkeyEl.value.trim() : "";
    base.trigger_mode = document.getElementById("trigger-mode-select").value;
    base.min_duration_ms = resolvedMinDuration;
    base.silence_rms_threshold = resolvedSilenceRms;
    base.filler_words = splitLines(document.getElementById("filler-words").value);
    base.restore_clipboard = document.getElementById("restore-clipboard").checked;
    base.clipboard_restore_delay_ms = resolvedClipboardDelay;
    base.wsl_terminal_processes = splitLines(document.getElementById("wsl-processes").value);
    base.default_output_destination = document.getElementById("default-output-destination").value;
    base.default_endpoint_url = defaultEndpoint ? defaultEndpoint : null;
    base.allow_external_endpoints = document.getElementById("allow-external-endpoints").checked;
    base.training = Object.assign({}, base.training, {
      keep_log: document.getElementById("training-keep-log").checked,
    });
    base.mode_behaviors = (base.mode_behaviors || []).map(function (mode) {
      const targetLang = typeof mode.translation_target_lang === "string" ? mode.translation_target_lang.trim() : "";
      return Object.assign({}, mode, {
        mode_name: (mode.mode_name || "").trim(),
        translation_target_lang: targetLang ? targetLang : null,
      });
    });
    return base;
  }

  async function copyText(text, label) {
    try {
      await navigator.clipboard.writeText(text);
      setFeedback(label + " をコピーしました", false);
    } catch (_err) {
      setFeedback("クリップボードへのコピーに失敗しました", true);
    }
  }

  async function loadDevices() {
    try {
      const devices = await invoke("list_input_devices");
      state.devices = devices || [];
      renderDevices(state.devices, state.config ? state.config.input_device_name : "");
    } catch (err) {
      setFeedback("マイク一覧取得失敗: " + String(err), true);
    }
  }

  async function refreshOutputDevices() {
    try {
      const devices = await invoke("list_output_devices");
      state.outputDevices = devices || [];
      renderOutputDevices(
        state.outputDevices,
        state.config ? state.config.output_device_name : ""
      );
    } catch (err) {
      setPlaybackStatus("再生機器一覧取得失敗: " + String(err), true);
    }
  }

  async function loadGlossarySummary() {
    try {
      const summary = await invoke("get_glossary_summary");
      renderGlossarySummary(summary);
    } catch (err) {
      setFeedback("辞書情報取得失敗: " + String(err), true);
    }
    await loadGlossaryLists();
  }

  const GLOSSARY_CHECK_DELAY_MS = 300;
  const UNMATCHED_APP_HINT = "ju では一致しない可能性があります（実行ファイル名で登録してください）";

  async function loadGlossaryLists() {
    try {
      const [terms, modes] = await Promise.all([
        invoke("list_glossary_terms"),
        invoke("list_glossary_modes"),
      ]);
      state.glossaryTerms = terms || [];
      state.glossaryModes = modes || [];
    } catch (err) {
      setFeedback("辞書の一覧取得失敗: " + String(err), true);
    }
    renderGlossaryTerms();
    renderGlossaryModes();
    renderModeBehaviors();
    updateGlossaryExistingHint();
  }

  function formatEditResult(successText, result) {
    const warnings = (result && result.warnings) || [];
    return warnings.length > 0 ? successText + "（注意: " + warnings.join(" / ") + "）" : successText;
  }

  // Runs a glossary save, reports it with setFeedback, then reloads the summary and lists.
  async function runGlossaryAction(btn, action, successText) {
    if (btn) btn.disabled = true;
    let ok = false;
    try {
      const result = await action();
      setFeedback(formatEditResult(successText, result), false);
      ok = true;
    } catch (err) {
      setFeedback("辞書の保存失敗: " + String(err), true);
    } finally {
      if (btn) btn.disabled = false;
    }
    await loadGlossarySummary();
    return ok;
  }

  function createRemoveMark(label, onClick) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "glossary-chip__remove";
    btn.textContent = "×";
    btn.title = label;
    btn.setAttribute("aria-label", label);
    btn.addEventListener("click", onClick);
    return btn;
  }

  function createGlossaryChip(text, removeLabel, onRemove) {
    const chip = document.createElement("span");
    chip.className = "chip glossary-chip";
    const label = document.createElement("span");
    label.textContent = text;
    chip.appendChild(label);
    chip.appendChild(createRemoveMark(removeLabel, onRemove));
    return chip;
  }

  function sameTermCount(term) {
    return state.glossaryTerms.filter(function (t) { return t.term === term; }).length;
  }

  function getAliasEntries(term) {
    if (Array.isArray(term.alias_entries)) {
      return term.alias_entries;
    }
    const fallbackScope = term.context_only ? { kind: "context_only" } : { kind: "global" };
    return (term.aliases || []).map(function (alias) {
      return { text: alias, scope: fallbackScope };
    });
  }

  function aliasMatchesScopeFilter(entry, filter) {
    if (!filter || filter === "all") return true;
    const scope = entry && entry.scope ? entry.scope : { kind: "global" };
    if (filter === "global") return scope.kind === "global";
    if (filter === "context_only") return scope.kind === "context_only";
    if (filter.indexOf("mode:") === 0) {
      const targetMode = filter.slice(5);
      return scope.kind === "modes" && Array.isArray(scope.modes) && scope.modes.indexOf(targetMode) >= 0;
    }
    return true;
  }

  function createScopeBadge(text, className, title) {
    const badge = document.createElement("span");
    badge.className = "scope-badge " + className;
    badge.textContent = text;
    if (title) badge.title = title;
    return badge;
  }

  function createAliasChipWithScope(entry, removeLabel, onRemove, knownModes) {
    const chip = document.createElement("span");
    chip.className = "chip glossary-chip";
    const label = document.createElement("span");
    label.textContent = entry.text;
    chip.appendChild(label);

    const scope = entry.scope || { kind: "global" };
    if (scope.kind === "global") {
      chip.appendChild(createScopeBadge("全アプリ", "scope-badge--global", "すべてのアプリで自動置換"));
    } else if (scope.kind === "context_only") {
      chip.appendChild(createScopeBadge("文脈のみ", "scope-badge--context", "自動置換せずヒントとしてのみ保持"));
    } else if (scope.kind === "modes") {
      (scope.modes || []).forEach(function (modeName) {
        const missing = !knownModes.has(modeName);
        chip.appendChild(
          createScopeBadge(
            missing ? modeName + " ※未定義" : modeName,
            missing ? "scope-badge--missing" : "scope-badge--mode",
            missing ? "このモードは辞書の app_modes / hex_modes に定義されていません" : "モード「" + modeName + "」でのみ自動置換"
          )
        );
      });
    }

    chip.appendChild(createRemoveMark(removeLabel, onRemove));
    return chip;
  }

  function renderGlossaryTerms() {
    const listEl = document.getElementById("glossary-term-list");
    const searchEl = document.getElementById("glossary-term-search");
    const filterEl = document.getElementById("glossary-scope-filter");
    const countEl = document.getElementById("glossary-term-count");
    if (!listEl) return;
    clearChildren(listEl);

    const query = searchEl ? searchEl.value.trim().toLowerCase() : "";
    const scopeFilter = filterEl ? filterEl.value : "all";
    const knownModes = new Set(state.glossaryModes.map(function (m) { return m.name; }));

    const shown = state.glossaryTerms.filter(function (t) {
      const entries = getAliasEntries(t);
      const textMatch = !query || [t.term, t.note || ""].concat(entries.map(function (e) { return e.text; })).some(function (text) {
        return String(text).toLowerCase().indexOf(query) >= 0;
      });
      if (!textMatch) return false;
      if (scopeFilter === "all") return true;
      if (entries.length === 0) {
        if (scopeFilter === "context_only") return Boolean(t.context_only);
        if (scopeFilter === "global") return !t.context_only;
        return false;
      }
      return entries.some(function (e) { return aliasMatchesScopeFilter(e, scopeFilter); });
    });

    if (countEl) {
      countEl.textContent = shown.length === state.glossaryTerms.length
        ? String(state.glossaryTerms.length) + " 件"
        : String(shown.length) + " / " + String(state.glossaryTerms.length) + " 件";
    }

    if (shown.length === 0) {
      appendHint(listEl, state.glossaryTerms.length === 0 ? "語がありません" : "一致する語がありません");
      return;
    }

    shown.forEach(function (t) {
      const card = document.createElement("div");
      card.className = "glossary-term-card";

      const header = document.createElement("div");
      header.className = "glossary-term-card__header";
      const name = document.createElement("span");
      name.className = "glossary-row__name";
      name.textContent = t.term;
      header.appendChild(name);
      if (t.context_only) {
        header.appendChild(createScopeBadge("既定: 文脈のみ", "scope-badge--context", "個別の指定がない別名は自動置換されません"));
      }
      const spacer = document.createElement("span");
      spacer.className = "glossary-row__spacer";
      header.appendChild(spacer);
      header.appendChild(
        createButton("語を削除", "btn btn--danger", function (event) {
          const count = sameTermCount(t.term);
          const message =
            count > 1
              ? "「" + t.term + "」を削除します。同じ表記の " + String(count) + " 件をすべて消します。よろしいですか？"
              : "「" + t.term + "」を削除します。よろしいですか？";
          if (!window.confirm(message)) return;
          void runGlossaryAction(event.currentTarget, function () {
            return invoke("remove_glossary_term", { term: t.term });
          }, "語を削除しました");
        })
      );
      card.appendChild(header);

      if (t.note && t.note.trim()) {
        const noteEl = document.createElement("div");
        noteEl.className = "glossary-term-card__note";
        noteEl.textContent = "メモ: " + t.note.trim();
        card.appendChild(noteEl);
      }

      const aliasesWrap = document.createElement("div");
      aliasesWrap.className = "glossary-term-card__aliases";
      const entries = getAliasEntries(t);
      if (entries.length === 0) {
        appendHint(aliasesWrap, "別名なし");
      } else {
        entries.forEach(function (entry) {
          aliasesWrap.appendChild(
            createAliasChipWithScope(
              entry,
              "別名「" + entry.text + "」を削除",
              function () {
                if (!window.confirm("「" + t.term + "」の別名「" + entry.text + "」を削除します。よろしいですか？")) return;
                void runGlossaryAction(null, function () {
                  return invoke("remove_glossary_alias", { term: t.term, alias: entry.text });
                }, "別名を削除しました");
              },
              knownModes
            )
          );
        });
      }
      card.appendChild(aliasesWrap);
      listEl.appendChild(card);
    });
  }

  function syncNewGlossaryModesUi() {
    const listEl = document.getElementById("glossary-new-modes-list");
    const emptyEl = document.getElementById("glossary-new-modes-empty");
    const modesRadio = document.querySelector('input[name="glossary-new-scope"][value="modes"]');
    if (!listEl || !emptyEl) return;

    const previouslyChecked = new Set();
    listEl.querySelectorAll('input[type="checkbox"]:checked').forEach(function (cb) {
      previouslyChecked.add(cb.value);
    });
    clearChildren(listEl);

    if (state.glossaryModes.length === 0) {
      emptyEl.hidden = false;
      if (modesRadio) modesRadio.disabled = true;
    } else {
      emptyEl.hidden = true;
      if (modesRadio) modesRadio.disabled = false;
      state.glossaryModes.forEach(function (m) {
        const label = document.createElement("label");
        label.className = "mode-check";
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.value = m.name;
        cb.checked = previouslyChecked.has(m.name);
        const span = document.createElement("span");
        span.textContent = m.name;
        label.appendChild(cb);
        label.appendChild(span);
        listEl.appendChild(label);
      });
    }
    syncNewGlossaryScopeVisibility();
  }

  function syncNewGlossaryScopeVisibility() {
    const checked = document.querySelector('input[name="glossary-new-scope"]:checked');
    const panel = document.getElementById("glossary-new-modes-panel");
    if (panel) panel.hidden = !checked || checked.value !== "modes";
  }

  function syncGlossaryScopeFilterOptions() {
    const filterEl = document.getElementById("glossary-scope-filter");
    if (!filterEl) return;
    const previous = filterEl.value || "all";
    clearChildren(filterEl);
    [
      { value: "all", label: "すべて" },
      { value: "global", label: "全アプリ" },
      { value: "context_only", label: "文脈のみ" },
    ].forEach(function (item) {
      const opt = document.createElement("option");
      opt.value = item.value;
      opt.textContent = item.label;
      filterEl.appendChild(opt);
    });
    state.glossaryModes.forEach(function (m) {
      const opt = document.createElement("option");
      opt.value = "mode:" + m.name;
      opt.textContent = "モード: " + m.name;
      filterEl.appendChild(opt);
    });
    const hasPrevious = Array.prototype.some.call(filterEl.options, function (opt) {
      return opt.value === previous;
    });
    filterEl.value = hasPrevious ? previous : "all";
  }

  function syncGlossaryModeDatalist() {
    const datalist = document.getElementById("glossary-mode-names");
    if (!datalist) return;
    clearChildren(datalist);
    state.glossaryModes.forEach(function (m) {
      const opt = document.createElement("option");
      opt.value = m.name;
      datalist.appendChild(opt);
    });
  }

  function renderGlossaryModes() {
    syncNewGlossaryModesUi();
    syncGlossaryScopeFilterOptions();
    syncGlossaryModeDatalist();
    renderGlossaryTerms();
    const listEl = document.getElementById("glossary-mode-list");
    const selectEl = document.getElementById("glossary-app-mode");
    if (selectEl) {
      const previous = selectEl.value;
      clearChildren(selectEl);
      state.glossaryModes.forEach(function (m) {
        const opt = document.createElement("option");
        opt.value = m.name;
        opt.textContent = m.name;
        selectEl.appendChild(opt);
      });
      if (state.glossaryModes.some(function (m) { return m.name === previous; })) {
        selectEl.value = previous;
      }
    }
    if (!listEl) return;
    clearChildren(listEl);
    if (state.glossaryModes.length === 0) {
      appendHint(listEl, "モードがありません");
      return;
    }
    state.glossaryModes.forEach(function (m) {
      const row = document.createElement("div");
      row.className = "glossary-row";
      const name = document.createElement("span");
      name.className = "glossary-row__name";
      name.textContent = m.name;
      row.appendChild(name);
      (m.apps || []).forEach(function (app) {
        const chip = createGlossaryChip(app.name, "アプリ「" + app.name + "」を外す", function () {
          if (!window.confirm("モード「" + m.name + "」からアプリ「" + app.name + "」を外します。よろしいですか？")) return;
          void runGlossaryAction(null, function () {
            return invoke("remove_app_from_mode", { mode: m.name, app: app.name });
          }, "アプリを外しました");
        });
        if (app.maybe_unmatched) {
          const mark = document.createElement("span");
          mark.className = "glossary-tag";
          mark.textContent = "※";
          chip.title = UNMATCHED_APP_HINT;
          chip.insertBefore(mark, chip.firstChild);
        }
        row.appendChild(chip);
      });
      const spacer = document.createElement("span");
      spacer.className = "glossary-row__spacer";
      row.appendChild(spacer);
      row.appendChild(
        createButton("モードを削除", "btn btn--danger", function (event) {
          if (!window.confirm("モード「" + m.name + "」を削除します。よろしいですか？")) return;
          void runGlossaryAction(event.currentTarget, function () {
            return invoke("remove_glossary_mode", { name: m.name });
          }, "モードを削除しました");
        })
      );
      listEl.appendChild(row);
    });
    const hasUnmatched = state.glossaryModes.some(function (m) {
      return (m.apps || []).some(function (app) { return app.maybe_unmatched; });
    });
    if (hasUnmatched) appendHint(listEl, "※ " + UNMATCHED_APP_HINT);
  }

  function readNewTermInput() {
    const checkedRadio = document.querySelector('input[name="glossary-new-scope"]:checked');
    const scopeKind = checkedRadio ? checkedRadio.value : "global";
    const selectedModes = [];
    document.querySelectorAll('#glossary-new-modes-list input[type="checkbox"]:checked').forEach(function (cb) {
      selectedModes.push(cb.value);
    });
    return {
      term: document.getElementById("glossary-new-term").value.trim(),
      aliases: splitLines(document.getElementById("glossary-new-aliases").value),
      scopeKind: scopeKind,
      modes: selectedModes,
      contextOnly: scopeKind === "context_only",
      note: document.getElementById("glossary-new-note").value.trim(),
    };
  }

  function updateGlossaryExistingHint() {
    const el = document.getElementById("glossary-add-existing");
    const termEl = document.getElementById("glossary-new-term");
    if (!el || !termEl) return;
    const term = termEl.value.trim();
    el.textContent = term && sameTermCount(term) > 0 ? "既存の語に別名を足します" : "";
  }

  function renderAliasWarnings(warnings) {
    const el = document.getElementById("glossary-add-warnings");
    if (!el) return;
    clearChildren(el);
    (warnings || []).forEach(function (text) {
      const li = document.createElement("li");
      li.textContent = text;
      el.appendChild(li);
    });
  }

  async function checkNewAliases() {
    const input = readNewTermInput();
    const seq = ++state.glossaryCheckSeq;
    if (input.aliases.length === 0) {
      renderAliasWarnings([]);
      return;
    }
    let warnings = [];
    try {
      warnings = await invoke("check_glossary_aliases", { term: input.term, aliases: input.aliases });
    } catch (_err) {
      warnings = [];
    }
    if (seq === state.glossaryCheckSeq) renderAliasWarnings(warnings);
  }

  function scheduleAliasCheck() {
    updateGlossaryExistingHint();
    if (state.glossaryCheckTimer) clearTimeout(state.glossaryCheckTimer);
    state.glossaryCheckTimer = setTimeout(function () {
      state.glossaryCheckTimer = null;
      void checkNewAliases();
    }, GLOSSARY_CHECK_DELAY_MS);
  }

  async function handleAddGlossaryTerm(event) {
    const input = readNewTermInput();
    if (!input.term || input.aliases.length === 0) {
      setFeedback("表記と別名を入力してください", true);
      return;
    }
    let scope;
    if (input.scopeKind === "modes") {
      if (input.modes.length === 0) {
        setFeedback("適用するモードを 1 つ以上選んでください", true);
        return;
      }
      scope = { kind: "modes", modes: input.modes };
    } else if (input.scopeKind === "context_only") {
      scope = { kind: "context_only" };
    } else {
      scope = { kind: "global" };
    }
    const ok = await runGlossaryAction(event.currentTarget, function () {
      return invoke("add_glossary_term", {
        term: input.term,
        aliases: input.aliases,
        contextOnly: input.contextOnly,
        note: input.note,
        scope: scope,
      });
    }, "辞書に追加しました");
    if (ok) {
      ["glossary-new-term", "glossary-new-aliases", "glossary-new-note"].forEach(function (id) {
        document.getElementById(id).value = "";
      });
      const globalRadio = document.querySelector('input[name="glossary-new-scope"][value="global"]');
      if (globalRadio) globalRadio.checked = true;
      document.querySelectorAll('#glossary-new-modes-list input[type="checkbox"]').forEach(function (cb) {
        cb.checked = false;
      });
      syncNewGlossaryScopeVisibility();
      renderAliasWarnings([]);
      updateGlossaryExistingHint();
    }
  }

  async function handleAddGlossaryMode(event) {
    const input = document.getElementById("glossary-new-mode");
    const name = input.value.trim();
    if (!name) {
      setFeedback("モード名を入力してください", true);
      return;
    }
    const ok = await runGlossaryAction(event.currentTarget, function () {
      return invoke("add_glossary_mode", { name: name });
    }, "モードを追加しました");
    if (ok) {
      input.value = "";
      document.getElementById("glossary-app-mode").value = name;
    }
  }

  async function handleAddAppToMode(event) {
    const mode = document.getElementById("glossary-app-mode").value;
    const appInput = document.getElementById("glossary-app-name");
    const app = appInput.value.trim();
    if (!mode || !app) {
      setFeedback("モードとアプリ名を選んでください", true);
      return;
    }
    const ok = await runGlossaryAction(event.currentTarget, function () {
      return invoke("add_app_to_mode", { mode: mode, app: app });
    }, "アプリを追加しました");
    if (ok) appInput.value = "";
  }

  function appendCandidateGroup(container, datalist, heading, names) {
    const h = document.createElement("h3");
    h.textContent = heading;
    container.appendChild(h);
    const list = document.createElement("ul");
    list.className = "chip-list";
    if (names.length === 0) {
      appendHint(container, "ありません");
    }
    names.forEach(function (name) {
      const li = document.createElement("li");
      li.appendChild(
        createButton(name, "chip", function () {
          document.getElementById("glossary-app-name").value = name;
        })
      );
      list.appendChild(li);
      const opt = document.createElement("option");
      opt.value = name;
      opt.label = heading;
      datalist.appendChild(opt);
    });
    container.appendChild(list);
  }

  async function handleLoadAppCandidates(event) {
    const btn = event.currentTarget;
    const container = document.getElementById("glossary-candidates");
    const datalist = document.getElementById("glossary-app-candidates");
    btn.disabled = true;
    try {
      const candidates = await invoke("get_app_candidates");
      clearChildren(container);
      clearChildren(datalist);
      appendCandidateGroup(container, datalist, "最近使ったアプリ", candidates.recent || []);
      appendCandidateGroup(container, datalist, "開いているウィンドウ", candidates.windows || []);
    } catch (err) {
      setFeedback("候補の取得失敗: " + String(err), true);
    } finally {
      btn.disabled = false;
    }
  }

  async function loadHistory() {
    const listEl = document.getElementById("history-list");
    if (!listEl) return;
    clearChildren(listEl);

    try {
      const records = await invoke("get_history");
      if (!records || records.length === 0) {
        const empty = document.createElement("p");
        empty.className = "hint";
        empty.textContent = "履歴はまだありません。";
        listEl.appendChild(empty);
        return;
      }

      records.forEach(function (rec) {
        const item = document.createElement("article");
        item.className = "subcard";

        const header = document.createElement("div");
        header.className = "subcard__header";

        const meta = document.createElement("div");
        meta.className = "history-meta";
        const modeText = rec.matched_mode ? rec.matched_mode : "既定";
        const headerText = rec.timestamp + " | " + rec.active_app + " | モード: " + modeText;
        meta.textContent = headerText;

        const detailLines = [headerText, "出力: " + (rec.final_text || "")];

        const copyBtn = document.createElement("button");
        copyBtn.type = "button";
        copyBtn.className = "btn";
        copyBtn.textContent = "コピー";
        copyBtn.addEventListener("click", function () {
          void copyText(rec.final_text || "", "履歴テキスト");
        });

        const copyDetailBtn = document.createElement("button");
        copyDetailBtn.type = "button";
        copyDetailBtn.className = "btn btn--secondary";
        copyDetailBtn.textContent = "詳細をコピー";

        const actions = document.createElement("div");
        actions.className = "row";
        actions.appendChild(copyBtn);
        actions.appendChild(copyDetailBtn);

        header.appendChild(meta);
        header.appendChild(actions);
        item.appendChild(header);

        const finalP = document.createElement("p");
        finalP.className = "history-body";
        finalP.textContent = detailLines[1];
        item.appendChild(finalP);

        if (rec.raw_text && rec.raw_text !== rec.final_text) {
          const rawLine = "認識: " + rec.raw_text;
          detailLines.push(rawLine);
          const rawP = document.createElement("p");
          rawP.className = "history-meta";
          rawP.textContent = rawLine;
          item.appendChild(rawP);
        }

        if (rec.translated_text) {
          const transLine = "翻訳: " + rec.translated_text;
          detailLines.push(transLine);
          const transP = document.createElement("p");
          transP.className = "history-meta";
          transP.textContent = transLine;
          item.appendChild(transP);
        }

        if (rec.audio) {
          const audioLine =
            "音響: " +
            String(rec.audio.duration_ms) +
            "ms / " +
            Number(rec.audio.rms_db).toFixed(1) +
            "dB / 音量 " +
            Number(rec.audio.normalized_volume).toFixed(2) +
            " / 感情 " +
            rec.audio.estimated_emotion;
          detailLines.push(audioLine);
          const audioP = document.createElement("p");
          audioP.className = "history-meta";
          audioP.textContent = audioLine;
          item.appendChild(audioP);
        }

        const detailText = detailLines.join("\n");
        copyDetailBtn.addEventListener("click", function () {
          void copyText(detailText, "履歴詳細");
        });

        listEl.appendChild(item);
      });
    } catch (err) {
      const errP = document.createElement("p");
      errP.className = "hint";
      errP.textContent = "履歴の読み込みに失敗しました: " + String(err);
      listEl.appendChild(errP);
    }
  }

  async function loadDiagnostics() {
    const out = document.getElementById("diagnostics-output");
    if (!out) return;
    try {
      const text = await invoke("get_diagnostics");
      out.textContent = text;
    } catch (err) {
      out.textContent = "診断情報の取得に失敗しました: " + String(err);
    }
  }

  const KEEP_LOG_OFF_CONFIRM = "保存済みのログ（文言と音声）を消します。ストックは残ります。よろしいですか？";
  const CLEAR_LOG_CONFIRM = "直近 24 時間の発話ログ（文言と音声）を今すぐ消します。ストックは残ります。よろしいですか？";
  const MS_PER_SECOND = 1000;
  const SECONDS_PER_MINUTE = 60;

  function isKeepLogOn(cfg) {
    return Boolean(cfg && cfg.training && cfg.training.keep_log);
  }

  function isTabActive(tabName) {
    const panel = document.getElementById("tab-" + tabName);
    return Boolean(panel && panel.classList.contains("is-active"));
  }

  function formatDurationMs(ms) {
    const totalSeconds = Number(ms) / MS_PER_SECOND;
    if (totalSeconds < SECONDS_PER_MINUTE) {
      return totalSeconds.toFixed(1) + " 秒";
    }
    const minutes = Math.floor(totalSeconds / SECONDS_PER_MINUTE);
    const seconds = Math.round(totalSeconds - minutes * SECONDS_PER_MINUTE);
    return String(minutes) + " 分 " + String(seconds) + " 秒";
  }

  function formatLocalTime(iso) {
    const date = new Date(iso);
    return Number.isNaN(date.getTime()) ? String(iso) : date.toLocaleString();
  }

  function createButton(label, className, onClick) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = className;
    btn.textContent = label;
    btn.addEventListener("click", onClick);
    return btn;
  }

  function createTextInput(value) {
    const input = document.createElement("input");
    input.type = "text";
    input.value = value || "";
    return input;
  }

  // Keeps unsaved edits of other rows across the reload that follows each training action.
  function createDraftInput(drafts, id, value) {
    const hasDraft = Object.prototype.hasOwnProperty.call(drafts, id);
    const input = createTextInput(hasDraft ? drafts[id] : value);
    input.addEventListener("input", function () {
      drafts[id] = input.value;
    });
    return input;
  }

  function pruneDrafts(drafts, items) {
    const live = new Set((items || []).map(function (item) { return item.id; }));
    Object.keys(drafts).forEach(function (id) {
      if (!live.has(id)) delete drafts[id];
    });
  }

  function appendHint(listEl, text) {
    const p = document.createElement("p");
    p.className = "hint";
    p.textContent = text;
    listEl.appendChild(p);
  }

  // Disables the button while `action` runs, then reloads the training tab.
  async function runTrainingAction(btn, action, successText, errorPrefix) {
    if (btn) btn.disabled = true;
    try {
      await action();
      if (successText) setFeedback(successText, false);
    } catch (err) {
      setFeedback(errorPrefix + ": " + String(err), true);
    } finally {
      if (btn) btn.disabled = false;
      await loadTraining();
    }
  }

  function renderTrainingSummary(summary) {
    const el = document.getElementById("training-summary");
    if (!el) return;
    el.textContent =
      "ストック " +
      String(summary.stock_count) +
      " 件（未書き出し " +
      String(summary.unexported_count) +
      " 件）／ 合計 " +
      formatDurationMs(summary.total_duration_ms) +
      " ／ ログ " +
      String(summary.log_count) +
      " 件";
  }

  // Stops the current playback and makes any in-flight start request stale.
  function stopPlayback(silent) {
    const pb = state.playback;
    const wasActive = Boolean(pb.button);
    pb.seq += 1;
    if (pb.button) pb.button.textContent = "再生";
    pb.button = null;
    if (wasActive) {
      invoke("stop_training_audio").catch(function () {});
      if (!silent) {
        setPlaybackStatus("再生を停止しました", false);
      }
    }
  }

  async function startPlayback(btn, source, id) {
    stopPlayback(true);
    const pb = state.playback;
    const seq = pb.seq;
    pb.button = btn;
    btn.textContent = "停止";
    const outputSelect = document.getElementById("training-output-device-select");
    const selectedDevice = outputSelect ? outputSelect.value : "";
    const deviceLabel = selectedDevice || "システムの既定出力";
    setPlaybackStatus("再生を開始しています…", false);
    try {
      await invoke("play_training_audio", {
        source: source,
        id: id,
        deviceName: selectedDevice ? selectedDevice : null,
      });
      if (seq !== pb.seq) {
        invoke("stop_training_audio").catch(function () {});
        return;
      }
      setPlaybackStatus("再生中…（" + deviceLabel + "）", false);
    } catch (err) {
      if (seq !== pb.seq) return;
      pb.seq += 1;
      if (pb.button === btn) {
        btn.textContent = "再生";
        pb.button = null;
      }
      setPlaybackStatus("再生失敗: " + String(err), true);
    }
  }

  function createPlayButton(source, id, enabled) {
    const btn = createButton("再生", "btn", function () {
      if (state.playback.button === btn) {
        stopPlayback(false);
      } else {
        void startPlayback(btn, source, id);
      }
    });
    btn.disabled = !enabled;
    return btn;
  }

  function renderTrainingLog(items) {
    const listEl = document.getElementById("training-log-list");
    if (!listEl) return;
    clearChildren(listEl);
    if (!items || items.length === 0) {
      appendHint(
        listEl,
        isKeepLogOn(state.config)
          ? "直近 24 時間の発話はありません。"
          : "発話ログは保存していません。上のチェックをオンにすると、これからの発話が残ります。"
      );
      return;
    }
    items.forEach(function (item) {
      const card = document.createElement("article");
      card.className = "subcard";

      const header = document.createElement("div");
      header.className = "subcard__header";
      const meta = document.createElement("div");
      meta.className = "history-meta";
      meta.textContent = formatLocalTime(item.recorded_at) + " | " + formatDurationMs(item.duration_ms);
      header.appendChild(meta);

      const drafts = state.trainingDrafts.log;
      const input = item.stocked ? createTextInput(item.source_text) : createDraftInput(drafts, item.id, item.source_text);
      const actions = document.createElement("div");
      actions.className = "row";
      const stockBtn = createButton("ストック", "btn", function () {
        void runTrainingAction(
          stockBtn,
          async function () {
            await invoke("stock_utterance", { id: item.id, transcription: input.value });
            delete drafts[item.id];
          },
          "ストックしました",
          "ストック失敗"
        );
      });
      // The input reverts to source_text on reload, so re-stocking here would overwrite the corrected text.
      stockBtn.disabled = !item.stockable || item.stocked;
      input.readOnly = item.stocked;
      actions.appendChild(createPlayButton("log", item.id, item.has_audio === true));
      actions.appendChild(stockBtn);
      header.appendChild(actions);
      card.appendChild(header);

      const row = document.createElement("div");
      row.className = "row";
      row.appendChild(input);
      card.appendChild(row);

      const notes = [];
      if (item.reason) notes.push("ストックできません: " + item.reason);
      if (item.stocked) notes.push("ストック済み（文言は下のストックの一覧で直せます）");
      if (notes.length > 0) {
        const note = document.createElement("p");
        note.className = "hint";
        note.textContent = notes.join(" ／ ");
        card.appendChild(note);
      }
      listEl.appendChild(card);
    });
  }

  function renderTrainingStock(items) {
    const listEl = document.getElementById("training-stock-list");
    if (!listEl) return;
    clearChildren(listEl);
    if (!items || items.length === 0) {
      appendHint(listEl, "ストックはまだありません。");
      return;
    }
    items.forEach(function (item) {
      const card = document.createElement("article");
      card.className = "subcard";

      const header = document.createElement("div");
      header.className = "subcard__header";
      const meta = document.createElement("div");
      meta.className = "history-meta";
      meta.textContent =
        formatLocalTime(item.recorded_at) +
        " | " +
        formatDurationMs(item.duration_ms) +
        " | " +
        (item.exported_at ? "書き出し済み (" + formatLocalTime(item.exported_at) + ")" : "未書き出し");
      header.appendChild(meta);

      const drafts = state.trainingDrafts.stock;
      const input = createDraftInput(drafts, item.id, item.transcription);
      const actions = document.createElement("div");
      actions.className = "row";
      const saveBtn = createButton("保存", "btn", function () {
        void runTrainingAction(
          saveBtn,
          async function () {
            await invoke("update_training_stock", { id: item.id, transcription: input.value });
            delete drafts[item.id];
          },
          "ストックの文言を保存しました",
          "保存失敗"
        );
      });
      const deleteBtn = createButton("削除", "btn btn--danger", function () {
        if (!window.confirm("このストック（文言と音声）を削除します。よろしいですか？")) return;
        void runTrainingAction(
          deleteBtn,
          async function () {
            await invoke("delete_training_stock", { id: item.id });
            delete drafts[item.id];
          },
          "ストックを削除しました",
          "削除失敗"
        );
      });
      actions.appendChild(createPlayButton("stock", item.id, true));
      actions.appendChild(saveBtn);
      actions.appendChild(deleteBtn);
      header.appendChild(actions);
      card.appendChild(header);

      const row = document.createElement("div");
      row.className = "row";
      row.appendChild(input);
      card.appendChild(row);
      listEl.appendChild(card);
    });
  }

  async function loadTraining() {
    state.trainingLoadSeq += 1;
    const seq = state.trainingLoadSeq;
    const results = await Promise.allSettled([
      invoke("get_training_summary"),
      invoke("get_training_log"),
      invoke("list_training_stock"),
    ]);
    // A newer reload started while this one was waiting; let it render instead.
    if (seq !== state.trainingLoadSeq) return;
    // Re-rendering removes the row whose "停止" button would stop the current playback.
    stopPlayback(true);

    const errors = [];
    const summaryEl = document.getElementById("training-summary");
    if (results[0].status === "fulfilled") {
      renderTrainingSummary(results[0].value);
    } else {
      if (summaryEl) summaryEl.textContent = "件数を読み込めません";
      errors.push(String(results[0].reason));
    }
    if (results[1].status === "fulfilled") {
      pruneDrafts(state.trainingDrafts.log, results[1].value);
      renderTrainingLog(results[1].value);
    } else {
      const logEl = document.getElementById("training-log-list");
      if (logEl) {
        clearChildren(logEl);
        appendHint(logEl, "発話ログを読み込めません: " + String(results[1].reason));
      }
      errors.push(String(results[1].reason));
    }
    if (results[2].status === "fulfilled") {
      pruneDrafts(state.trainingDrafts.stock, results[2].value);
      renderTrainingStock(results[2].value);
    } else {
      const stockEl = document.getElementById("training-stock-list");
      if (stockEl) {
        clearChildren(stockEl);
        appendHint(stockEl, "ストックを読み込めません: " + String(results[2].reason));
      }
      errors.push(String(results[2].reason));
    }
    if (errors.length > 0) {
      setFeedback("学習データの読み込み失敗: " + errors[0], true);
    }
  }

  function handleKeepLogChange() {
    const checkbox = document.getElementById("training-keep-log");
    if (!checkbox.checked && isKeepLogOn(state.config) && !window.confirm(KEEP_LOG_OFF_CONFIRM)) {
      checkbox.checked = true;
      return;
    }
    scheduleAutoSave(0);
  }

  function handleClearTrainingLog() {
    if (!window.confirm(CLEAR_LOG_CONFIRM)) return;
    void runTrainingAction(
      document.getElementById("clear-training-log-btn"),
      function () {
        return invoke("clear_training_log");
      },
      "発話ログを消去しました",
      "ログ消去失敗"
    );
  }

  async function handleExportTraining() {
    const btn = document.getElementById("export-training-btn");
    const resultEl = document.getElementById("training-export-result");
    if (btn) btn.disabled = true;
    let parentDir;
    try {
      parentDir = await invoke("pick_export_dir");
    } catch (err) {
      setFeedback("フォルダ選択失敗: " + String(err), true);
      return;
    } finally {
      if (btn && !parentDir) btn.disabled = false;
    }
    if (!parentDir) return;
    const onlyUnexported = document.getElementById("training-only-unexported").checked;
    if (resultEl) resultEl.textContent = "";
    await runTrainingAction(
      btn,
      async function () {
        setFeedback("書き出し中…", false);
        const res = await invoke("export_training_data", {
          parentDir: parentDir,
          onlyUnexported: onlyUnexported,
        });
        if (resultEl) {
          resultEl.textContent =
            "書き出しました: " +
            String(res.dir) +
            "（" +
            String(res.count) +
            " 件 / train " +
            String(res.train_count) +
            " / validation " +
            String(res.validation_count) +
            " / 合計 " +
            formatDurationMs(res.total_duration_ms) +
            "）";
        }
      },
      "学習データを書き出しました",
      "書き出し失敗"
    );
  }

  function hasEmptyModeName(cfg) {
    return (cfg.mode_behaviors || []).some(function (mode) {
      return !mode.mode_name || !mode.mode_name.trim();
    });
  }

  function scheduleAutoSave(delayMs) {
    if (!state.initialized || !state.config) return;
    if (state.autoSaveTimer) {
      clearTimeout(state.autoSaveTimer);
      state.autoSaveTimer = null;
    }
    const delay = typeof delayMs === "number" ? delayMs : 400;
    if (delay <= 0) {
      void runAutoSave();
    } else {
      state.autoSaveTimer = setTimeout(function () {
        state.autoSaveTimer = null;
        void runAutoSave();
      }, delay);
    }
  }

  async function runAutoSave() {
    if (!state.config) return;
    if (state.isSaving) {
      state.autoSavePending = true;
      return;
    }

    const payload = collectConfigFromForm(false);
    if (hasEmptyModeName(payload)) {
      setFeedback("モード名を入力すると自動保存されます", false);
      return;
    }

    state.isSaving = true;
    state.autoSavePending = false;
    setFeedback("保存中…", false);
    const prevGlossaryPath = state.config.glossary_path || "";
    const prevWhisperDevice = state.config.whisper_device;
    const prevKeepLog = isKeepLogOn(state.config);
    try {
      const saved = await invoke("save_config", { config: payload });
      state.config = JSON.parse(JSON.stringify(saved));
      if (saved.model_path && saved.whisper_device !== prevWhisperDevice) {
        setFeedback("音声認識モデルを読み込んでいます…", false);
        await invoke("reload_model");
      }
      renderInstallButtons();
      if ((saved.glossary_path || "") !== prevGlossaryPath) {
        await loadGlossarySummary();
      }
      if (isKeepLogOn(saved) !== prevKeepLog && isTabActive("training")) {
        void loadTraining();
      }
      renderStatus(await invoke("get_status"));
      setFeedback("自動保存しました ✓", false);
    } catch (err) {
      setFeedback("保存エラー: " + String(err), true);
    } finally {
      state.isSaving = false;
      if (state.autoSavePending) {
        state.autoSavePending = false;
        void runAutoSave();
      }
    }
  }

  const MODEL_PATH_FIELDS = {
    whisper: "model_path",
    kotoba_whisper: "model_path",
    kanaria: "model_path",
    plamo: "translation_model_path",
    llama_server: "llama_server_path",
  };

  function renderInstallButtons() {
    document.querySelectorAll("[data-model-preset]").forEach((button) => {
      const { modelPreset, modelName, installLabel } = button.dataset;
      button.hidden = !state.availableModelPresets.has(modelPreset);
      const path = state.installedModels[modelPreset];
      const configured = Boolean(path && path === state.config?.[MODEL_PATH_FIELDS[modelPreset]]);
      button.disabled = state.installingModel || configured;
      if (configured) {
        button.textContent = modelName + "（設定済み）";
      } else {
        button.textContent = path ? modelName + " を使用する" : installLabel;
      }
    });
    document.getElementById("whisper-device-field").hidden = !state.availableModelPresets.has("whisper");
  }

  async function handleInstallModel(preset) {
    if (state.installingModel) return;
    const server = preset === "llama_server";
    const translation = preset === "plamo";
    const input = document.getElementById(server ? "llama-server-path" : translation ? "translation-model-path" : "model-path");
    const status = document.getElementById(server || translation ? "translation-install-status" : "recognition-install-status");
    const previousPath = input.value;
    state.installingModel = true;
    renderInstallButtons();
    status.hidden = false;
    let path = state.installedModels[preset];
    try {
      if (!path) {
        status.textContent = "インストールを準備しています…";
        const { Channel } = getTauri().core;
        const onProgress = new Channel();
        onProgress.onmessage = (percent) => {
          status.textContent = "ダウンロード・検証中… " + percent + "%";
        };
        path = server
          ? await invoke("install_llama_server", { onProgress })
          : await invoke("install_model", { preset, onProgress });
        onProgress.onmessage = () => {};
        state.installedModels[preset] = path;
        if (input.value !== previousPath) {
          status.textContent = "インストール済み。切り替えるには「使用する」を押してください。";
          return;
        }
      }
      input.value = path;
      status.textContent = "インストール済み";
      if (server) {
        await saveLlamaServerPath();
      } else {
        await (translation ? handleReloadTranslationModel(true) : handleReloadModel());
      }
    } catch (err) {
      status.textContent = (path ? "設定に失敗しました。 " : "インストールに失敗しました。 ") + String(err);
    } finally {
      state.installingModel = false;
      renderInstallButtons();
    }
  }

  async function handleBrowseModel() {
    const input = document.getElementById("model-path");
    if (!input) return;
    try {
      const selected = await invoke("pick_model_file", {
        initialPath: input.value.trim() || null,
      });
      if (typeof selected === "string" && selected.length > 0) {
        input.value = selected;
        await handleReloadModel();
      }
    } catch (err) {
      setFeedback("モデル選択失敗: " + String(err), true);
    }
  }

  async function handleBrowseGlossary() {
    const input = document.getElementById("glossary-path");
    if (!input) return;
    try {
      const selected = await invoke("pick_glossary_file", {
        initialPath: input.value.trim() || null,
      });
      if (typeof selected === "string" && selected.length > 0) {
        input.value = selected;
        const payload = collectConfigFromForm();
        const saved = await invoke("save_config", { config: payload });
        applyConfigToForm(saved);
        await loadGlossarySummary();
        setFeedback("辞書ファイルを読み込み・保存しました", false);
      }
    } catch (err) {
      setFeedback("辞書読込失敗: " + String(err), true);
    }
  }

  async function handleBrowseTranslationModel() {
    const input = document.getElementById("translation-model-path");
    if (!input) return;
    try {
      const selected = await invoke("pick_translation_model_file", {
        initialPath: input.value.trim() || null,
      });
      if (typeof selected === "string" && selected.length > 0) {
        input.value = selected;
        await handleReloadTranslationModel(true);
      }
    } catch (err) {
      setFeedback("翻訳モデル選択失敗: " + String(err), true);
    }
  }

  async function handleBrowseLlamaServer() {
    const input = document.getElementById("llama-server-path");
    if (!input) return;
    try {
      const selected = await invoke("pick_llama_server_file", {
        initialPath: input.value.trim() || null,
      });
      if (typeof selected === "string" && selected.length > 0) {
        input.value = selected;
        await saveLlamaServerPath();
      }
    } catch (err) {
      setFeedback("llama-server 選択失敗: " + String(err), true);
    }
  }

  async function saveLlamaServerPath() {
    if (document.getElementById("translation-model-path").value.trim()) {
      await handleReloadTranslationModel(true);
      return;
    }
    const saved = await invoke("save_config", { config: collectConfigFromForm() });
    applyConfigToForm(saved);
    setFeedback("llama-server のパスを保存しました。続けて翻訳モデルを指定してください", false);
  }

  async function handleReloadTranslationModel(saveOnlyForJapanese = false) {
    const btn = document.getElementById("reload-translation-model-btn");
    if (btn) btn.disabled = true;
    try {
      const payload = collectConfigFromForm();
      const saved = await invoke("save_config", { config: payload });
      applyConfigToForm(saved);
      if (saveOnlyForJapanese && saved.default_language_output === "japanese_only") {
        setFeedback("翻訳モデルの設定を保存しました", false);
        return;
      }
      setFeedback("翻訳モデルを読み込んでいます (llama-server 起動中)…", false);
      const res = await invoke("reload_translation_model");
      renderStatus(await invoke("get_status"));
      setFeedback("翻訳モデルを読み込みました (" + String(res.model_path) + ")", false);
    } catch (err) {
      try {
        renderStatus(await invoke("get_status"));
      } catch (_ignored) {
        // keep the original error visible
      }
      setFeedback("翻訳モデル読込失敗: " + String(err), true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  async function handleUnloadTranslationModel() {
    try {
      const updated = await invoke("unload_translation_model");
      setDefaultLanguageOutputDisplay(
        updated && updated.default_language_output ? updated.default_language_output : "japanese_only"
      );
      renderStatus(await invoke("get_status"));
      setFeedback("翻訳モデルを停止しました (llama-server 終了・既定出力言語を「日本語のみ」に戻しました)", false);
    } catch (err) {
      try {
        renderStatus(await invoke("get_status"));
      } catch (_ignored) {
        // keep the original error visible
      }
      setFeedback("翻訳モデル停止失敗: " + String(err), true);
    }
  }

  async function handleOutputLanguageOrBilingualChange(changedTargetLang) {
    const langSelect = document.getElementById("output-language-select");
    const targetInput = document.getElementById("translation-target-lang");
    if (!langSelect) return;

    if (changedTargetLang && PRESET_TARGET_LANGS.indexOf(langSelect.value) >= 0 && targetInput) {
      targetInput.value = langSelect.value;
    }
    syncTranslationSectionVisibility();

    const nextMode = getLanguageOutputModeFromUi();
    if (nextMode !== "japanese_only" && !state.translationModelLoaded &&
        !(state.config && String(state.config.translation_model_path || "").trim())) {
      setFeedback("翻訳モデルのパスを設定してください", false);
      return;
    }

    try {
      if (nextMode === "japanese_only") {
        const saved = await invoke("set_default_language_output", { mode: nextMode });
        if (state.config && saved) {
          state.config.default_language_output = saved.default_language_output;
        }
        setFeedback("出力言語を「日本語（翻訳なし）」に変更しました", false);
        return;
      }

      const selectedTarget = getTargetLangFromUi();
      const updated = state.config ? JSON.parse(JSON.stringify(state.config)) : collectConfigFromForm();
      updated.default_language_output = nextMode;
      updated.translation_target_lang = selectedTarget;
      const saved = await invoke("save_config", { config: updated });
      if (saved) {
        state.config = JSON.parse(JSON.stringify(saved));
      }
      renderStatus(await invoke("get_status"));
      setFeedback("出力言語を「" + selectedTarget + "」に変更しました", false);
    } catch (err) {
      if (state.config) {
        setDefaultLanguageOutputDisplay(state.config.default_language_output || "japanese_only");
      }
      setFeedback("出力言語の変更失敗: " + String(err), true);
    }
  }

  const SUPPORTED_HOTKEY_CODES = new Set([
    "Space",
    "Tab",
    "Enter",
    "Backspace",
    "Delete",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Backquote",
    "Minus",
    "Equal",
    "BracketLeft",
    "BracketRight",
    "Backslash",
    "Semicolon",
    "Quote",
    "Comma",
    "Period",
    "Slash",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadAdd",
    "NumpadSubtract",
    "NumpadMultiply",
    "NumpadDivide",
    "NumpadDecimal",
    "Pause",
    "ScrollLock",
    "PrintScreen",
  ]);

  function isModifierCode(code) {
    return (
      code === "ControlLeft" ||
      code === "ControlRight" ||
      code === "AltLeft" ||
      code === "AltRight" ||
      code === "ShiftLeft" ||
      code === "ShiftRight" ||
      code === "MetaLeft" ||
      code === "MetaRight"
    );
  }

  function normalizeHotkeyCode(code) {
    if (!code) return null;
    const keyMatch = /^Key([A-Z])$/.exec(code);
    if (keyMatch) return keyMatch[1];
    const digitMatch = /^Digit([0-9])$/.exec(code);
    if (digitMatch) return digitMatch[1];
    const fnMatch = /^F([1-9]|1[0-9]|2[0-4])$/.exec(code);
    if (fnMatch) return "F" + fnMatch[1];
    if (SUPPORTED_HOTKEY_CODES.has(code)) return code;
    return null;
  }

  // Maps a modifier KeyboardEvent.code to the side-specific single-modifier
  // hotkey name understood by the backend (e.g. "ControlRight" -> "RightCtrl").
  function sidedModifierName(code) {
    switch (code) {
      case "ControlLeft":
        return "LeftCtrl";
      case "ControlRight":
        return "RightCtrl";
      case "AltLeft":
        return "LeftAlt";
      case "AltRight":
        return "RightAlt";
      case "ShiftLeft":
        return "LeftShift";
      case "ShiftRight":
        return "RightShift";
      default:
        return null;
    }
  }

  function formatModifiers(event) {
    const mods = [];
    if (event.ctrlKey) mods.push("Ctrl");
    if (event.altKey) mods.push("Alt");
    if (event.shiftKey) mods.push("Shift");
    if (event.metaKey) mods.push("Super");
    return mods;
  }

  function setQuickHotkeyInputs(value) {
    ["quick-hotkey-input", "glossary-quick-hotkey-input"].forEach(function (id) {
      const el = document.getElementById(id);
      if (el) el.value = value;
    });
  }

  function hotkeyTargetElements(target) {
    if (target === "quick-input") {
      return {
        input: document.getElementById("quick-hotkey-input"),
        btn: document.getElementById("record-quick-hotkey-btn"),
        allowSingleModifier: false,
      };
    }
    if (target === "quick-glossary") {
      return {
        input: document.getElementById("glossary-quick-hotkey-input"),
        btn: document.getElementById("record-glossary-quick-hotkey-btn"),
        allowSingleModifier: false,
      };
    }
    return {
      input: document.getElementById("hotkey-input"),
      btn: document.getElementById("record-hotkey-btn"),
      allowSingleModifier: true,
    };
  }

  function stopHotkeyRecording(restoreValue) {
    if (!state.isRecordingHotkey) return;
    const target = state.recordingHotkeyTarget;
    state.isRecordingHotkey = false;
    state.pendingSingleModifier = null;
    window.removeEventListener("keydown", handleHotkeyCaptureKeyDown, true);
    window.removeEventListener("keyup", handleHotkeyCaptureKeyUp, true);

    const els = hotkeyTargetElements(target);
    if (els.input) {
      els.input.classList.remove("hotkey-recording");
      if (restoreValue) {
        els.input.value = state.hotkeyBeforeRecord;
      }
    }
    if (els.btn) {
      els.btn.textContent = "キーを記録";
    }
  }

  function handleHotkeyCaptureKeyDown(event) {
    if (!state.isRecordingHotkey) return;
    event.preventDefault();
    event.stopPropagation();

    const els = hotkeyTargetElements(state.recordingHotkeyTarget);
    const input = els.input;
    if (!input) {
      stopHotkeyRecording(false);
      return;
    }

    const mods = formatModifiers(event);
    if (event.code === "Escape" && mods.length === 0) {
      stopHotkeyRecording(true);
      setFeedback("ホットキーの変更をキャンセルしました", false);
      return;
    }

    if (isModifierCode(event.code)) {
      const sided = sidedModifierName(event.code);
      if (els.allowSingleModifier && mods.length === 1 && mods[0] !== "Super" && sided) {
        state.pendingSingleModifier = sided;
        input.value = sided + "+... (離すと単体登録)";
      } else {
        state.pendingSingleModifier = null;
        input.value = mods.length > 0 ? mods.join("+") + "+..." : "キーを押してください...";
      }
      return;
    }

    state.pendingSingleModifier = null;
    const normalized = normalizeHotkeyCode(event.code);
    if (!normalized) {
      setFeedback("このキーはグローバルホットキーとして登録できません: " + String(event.code), true);
      return;
    }
    if (!els.allowSingleModifier && mods.length === 0) {
      setFeedback("単語登録ホットキーには Ctrl / Alt / Shift などとの組み合わせを指定してください", true);
      return;
    }

    const spec = mods.concat([normalized]).join("+");
    if (els.allowSingleModifier) {
      input.value = spec;
    } else {
      setQuickHotkeyInputs(spec);
    }
    stopHotkeyRecording(false);
    scheduleAutoSave(0);
  }

  function handleHotkeyCaptureKeyUp(event) {
    if (!state.isRecordingHotkey) return;
    if (!isModifierCode(event.code) || !state.pendingSingleModifier) return;
    event.preventDefault();
    event.stopPropagation();

    const input = hotkeyTargetElements(state.recordingHotkeyTarget).input;
    const spec = state.pendingSingleModifier;
    if (input && spec) {
      input.value = spec;
      stopHotkeyRecording(false);
      scheduleAutoSave(0);
    }
  }

  function startHotkeyRecording(target) {
    const resolvedTarget =
      target === "quick-input" || target === "quick-glossary" ? target : "main";
    if (state.isRecordingHotkey) {
      const sameTarget = state.recordingHotkeyTarget === resolvedTarget;
      stopHotkeyRecording(true);
      if (sameTarget) {
        setFeedback("ホットキーの変更をキャンセルしました", false);
        return;
      }
    }

    const els = hotkeyTargetElements(resolvedTarget);
    if (!els.input) return;

    state.recordingHotkeyTarget = resolvedTarget;
    state.hotkeyBeforeRecord = els.input.value.trim();
    if (resolvedTarget === "main" && !state.hotkeyBeforeRecord) {
      state.hotkeyBeforeRecord = DEFAULT_HOTKEY;
    }
    state.pendingSingleModifier = null;
    state.isRecordingHotkey = true;
    els.input.value = "キーを押してください...";
    els.input.classList.add("hotkey-recording");
    if (els.btn) {
      els.btn.textContent = "キャンセル";
    }
    els.input.focus();
    window.addEventListener("keydown", handleHotkeyCaptureKeyDown, true);
    window.addEventListener("keyup", handleHotkeyCaptureKeyUp, true);
  }

  function resetHotkeyToDefault() {
    stopHotkeyRecording(false);
    const input = document.getElementById("hotkey-input");
    if (!input) return;
    input.value = DEFAULT_HOTKEY;
    scheduleAutoSave(0);
  }

  function setQuickHotkey(value) {
    stopHotkeyRecording(false);
    setQuickHotkeyInputs(value);
    scheduleAutoSave(0);
  }

  async function handleReloadModel() {
    const btn = document.getElementById("reload-model-btn");
    if (btn) btn.disabled = true;
    try {
      const payload = collectConfigFromForm();
      const saved = await invoke("save_config", { config: payload });
      applyConfigToForm(saved);
      setFeedback("モデルを読み込んでいます…", false);
      const res = await invoke("reload_model");
      renderStatus(await invoke("get_status"));
      setFeedback("モデルを読み込みました (" + String(res.backend).toUpperCase() + ")", false);
    } catch (err) {
      try {
        renderStatus(await invoke("get_status"));
      } catch (_ignored) {
        // keep the original error visible
      }
      setFeedback("モデル読込失敗: " + String(err), true);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  function wireEvents() {
    document.querySelectorAll("[data-model-preset]").forEach((button) => {
      button.dataset.installLabel = button.textContent;
      button.addEventListener("click", () => void handleInstallModel(button.dataset.modelPreset));
    });

    document.querySelectorAll(".tab").forEach(function (btn) {
      btn.addEventListener("click", function () {
        switchTab(btn.dataset.tab);
      });
    });

    document.getElementById("refresh-devices-btn").addEventListener("click", function () {
      void loadDevices();
    });
    document.getElementById("refresh-output-devices-btn").addEventListener("click", function () {
      void refreshOutputDevices();
    });
    [
      "input-device-select",
      "pre-recording-enabled",
      "pre-recording-seconds",
      "training-output-device-select",
      "badge-position-select",
      "startup-enabled",
      "trigger-mode-select",
      "restore-clipboard",
      "default-output-destination",
      "allow-external-endpoints",
      "model-path",
      "whisper-device-select",
      "translation-model-path",
      "llama-server-path",
      "glossary-path",
    ].forEach(function (id) {
      const el = document.getElementById(id);
      if (el) {
        el.addEventListener("change", function () {
          scheduleAutoSave(0);
        });
      }
    });
    [
      "min-duration-ms",
      "silence-rms-threshold",
      "filler-words",
      "clipboard-restore-delay-ms",
      "wsl-processes",
      "default-endpoint-url",
    ].forEach(function (id) {
      const el = document.getElementById(id);
      if (el) {
        el.addEventListener("input", function () {
          scheduleAutoSave(400);
        });
        el.addEventListener("change", function () {
          scheduleAutoSave(0);
        });
      }
    });
    document.getElementById("browse-model-btn").addEventListener("click", function () {
      void handleBrowseModel();
    });
    document.getElementById("browse-glossary-btn").addEventListener("click", function () {
      void handleBrowseGlossary();
    });
    document.getElementById("reload-model-btn").addEventListener("click", function () {
      void handleReloadModel();
    });
    document.getElementById("browse-translation-model-btn").addEventListener("click", function () {
      void handleBrowseTranslationModel();
    });
    document.getElementById("browse-llama-server-btn").addEventListener("click", function () {
      void handleBrowseLlamaServer();
    });
    document.getElementById("reload-translation-model-btn").addEventListener("click", function () {
      void handleReloadTranslationModel();
    });
    document.getElementById("unload-translation-model-btn").addEventListener("click", function () {
      void handleUnloadTranslationModel();
    });
    document.getElementById("unload-translation-model-quick-btn").addEventListener("click", function () {
      void handleUnloadTranslationModel();
    });
    document.getElementById("output-language-select").addEventListener("change", function () {
      void handleOutputLanguageOrBilingualChange(true);
    });
    document.getElementById("translation-target-lang").addEventListener("change", function () {
      void handleOutputLanguageOrBilingualChange(false);
    });
    document.getElementById("bilingual-output-checkbox").addEventListener("change", function () {
      void handleOutputLanguageOrBilingualChange(false);
    });
    document.getElementById("hotkey-input").addEventListener("click", function () {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "main") {
        startHotkeyRecording("main");
      }
    });
    document.getElementById("hotkey-input").addEventListener("blur", function (event) {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "main") return;
      const recordBtn = document.getElementById("record-hotkey-btn");
      if (event.relatedTarget && event.relatedTarget === recordBtn) {
        return;
      }
      stopHotkeyRecording(true);
    });
    document.getElementById("record-hotkey-btn").addEventListener("click", function () {
      startHotkeyRecording("main");
    });
    document.getElementById("reset-hotkey-btn").addEventListener("click", function () {
      resetHotkeyToDefault();
    });
    document.getElementById("quick-hotkey-input").addEventListener("click", function () {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "quick-input") {
        startHotkeyRecording("quick-input");
      }
    });
    document.getElementById("quick-hotkey-input").addEventListener("blur", function (event) {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "quick-input") return;
      const recordBtn = document.getElementById("record-quick-hotkey-btn");
      if (event.relatedTarget && event.relatedTarget === recordBtn) {
        return;
      }
      stopHotkeyRecording(true);
    });
    document.getElementById("record-quick-hotkey-btn").addEventListener("click", function () {
      startHotkeyRecording("quick-input");
    });
    document.getElementById("clear-quick-hotkey-btn").addEventListener("click", function () {
      setQuickHotkey("");
    });
    document.getElementById("glossary-quick-hotkey-input").addEventListener("click", function () {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "quick-glossary") {
        startHotkeyRecording("quick-glossary");
      }
    });
    document.getElementById("glossary-quick-hotkey-input").addEventListener("blur", function (event) {
      if (!state.isRecordingHotkey || state.recordingHotkeyTarget !== "quick-glossary") return;
      const recordBtn = document.getElementById("record-glossary-quick-hotkey-btn");
      if (event.relatedTarget && event.relatedTarget === recordBtn) {
        return;
      }
      stopHotkeyRecording(true);
    });
    document.getElementById("record-glossary-quick-hotkey-btn").addEventListener("click", function () {
      startHotkeyRecording("quick-glossary");
    });
    document.getElementById("clear-glossary-quick-hotkey-btn").addEventListener("click", function () {
      setQuickHotkey("");
    });
    document.getElementById("add-mode-btn").addEventListener("click", function () {
      if (!state.config) return;
      state.config.mode_behaviors = state.config.mode_behaviors || [];
      state.config.mode_behaviors.push({
        mode_name: "",
        initial_prompt: null,
        language_output: "japanese_only",
        translation_target_lang: null,
        bilingual_template: "{ja}\n{en}",
        remove_fillers: true,
        strip_trailing_period: false,
        paste_shortcut_override: null,
        output_destination: "active_window_paste",
        endpoint_url: null,
        disabled: false,
      });
      renderModeBehaviors();
    });
    document.getElementById("refresh-history-btn").addEventListener("click", function () {
      void loadHistory();
    });
    document.getElementById("training-keep-log").addEventListener("change", handleKeepLogChange);
    document.getElementById("clear-training-log-btn").addEventListener("click", handleClearTrainingLog);
    document.getElementById("refresh-training-btn").addEventListener("click", function () {
      void loadTraining();
    });
    document.getElementById("export-training-btn").addEventListener("click", function () {
      void handleExportTraining();
    });
    ["glossary-new-term", "glossary-new-aliases"].forEach(function (id) {
      document.getElementById(id).addEventListener("input", scheduleAliasCheck);
    });
    document.querySelectorAll('input[name="glossary-new-scope"]').forEach(function (radio) {
      radio.addEventListener("change", syncNewGlossaryScopeVisibility);
    });
    document.getElementById("glossary-add-btn").addEventListener("click", handleAddGlossaryTerm);
    document.getElementById("glossary-term-search").addEventListener("input", renderGlossaryTerms);
    document.getElementById("glossary-scope-filter").addEventListener("change", renderGlossaryTerms);
    document.getElementById("glossary-add-mode-btn").addEventListener("click", handleAddGlossaryMode);
    document.getElementById("glossary-add-app-btn").addEventListener("click", handleAddAppToMode);
    document
      .getElementById("glossary-load-candidates-btn")
      .addEventListener("click", handleLoadAppCandidates);
    document.getElementById("refresh-diagnostics-btn").addEventListener("click", function () {
      void loadDiagnostics();
    });
    document.getElementById("copy-diagnostics-btn").addEventListener("click", function () {
      const out = document.getElementById("diagnostics-output");
      void copyText(out ? out.textContent : "", "診断情報");
    });
  }

  async function invokeWithStartupRetry(cmd) {
    let lastErr;
    for (let attempt = 0; attempt < 6; attempt += 1) {
      try {
        return await invoke(cmd);
      } catch (err) {
        lastErr = err;
        await new Promise(function (resolve) {
          setTimeout(resolve, 100);
        });
      }
    }
    throw lastErr;
  }

  // The main window starts hidden (tauri.conf.json) so an empty form is never shown.
  async function showMainWindow() {
    const tauri = getTauri();
    if (!tauri || !tauri.window) return;
    try {
      const win = tauri.window.getCurrentWindow();
      await win.show();
      await win.setFocus();
    } catch (err) {
      setFeedback("ウインドウ表示失敗: " + String(err), true);
    }
  }

  async function init() {
    wireEvents();

    const tauri = getTauri();
    if (!tauri || !tauri.core || !tauri.event) {
      setFeedback("Tauri ランタイム外で表示しています", true);
      return;
    }

    try {
      const [cfgRes, statusRes, installedRes, presetsRes] = await Promise.allSettled([
        invokeWithStartupRetry("get_config"),
        invokeWithStartupRetry("get_status"),
        invoke("get_installed_models"),
        invoke("get_available_model_presets"),
      ]);
      if (presetsRes.status === "fulfilled") {
        state.availableModelPresets = new Set(presetsRes.value);
      }
      if (installedRes.status === "fulfilled") {
        state.installedModels = installedRes.value;
      }
      renderInstallButtons();
      // After get_config so backend state is managed; not awaited (the mic/output list can be slow).
      const devicesPromise = loadDevices();
      const outputDevicesPromise = refreshOutputDevices();
      if (cfgRes.status === "fulfilled" && cfgRes.value) {
        applyConfigToForm(cfgRes.value);
      }
      if (statusRes.status === "fulfilled" && statusRes.value) {
        renderStatus(statusRes.value);
      }
      if (cfgRes.status === "rejected") {
        setFeedback("設定読込失敗: " + String(cfgRes.reason), true);
      }
      state.initialized = true;
      if (await invoke("show_window_on_launch").catch(function () { return true; })) {
        await showMainWindow();
      }
      await devicesPromise;
      await outputDevicesPromise;
      await loadGlossarySummary();
      await loadDiagnostics();
    } catch (err) {
      setFeedback("初期読込失敗: " + String(err), true);
      await showMainWindow();
    }

    await tauri.event.listen("ju:status-changed", function (event) {
      renderStatus(event.payload);
    });
    await tauri.event.listen("ju:badge-moved", function (event) {
      if (!state.config || !event.payload) return;
      state.config.badge_drag_position = event.payload;
      renderBadgePositionSelect(state.config);
    });
    await tauri.event.listen("ju:open-tab", function (event) {
      if (typeof event.payload === "string") {
        switchTab(event.payload);
      }
    });
    await tauri.event.listen("ju:glossary-updated", function () {
      void loadGlossarySummary();
    });
    await tauri.event.listen("ju://training-playback-ended", function (event) {
      const pb = state.playback;
      if (pb.button) pb.button.textContent = "再生";
      pb.button = null;
      const payload = event && event.payload;
      if (payload && payload.error) {
        setPlaybackStatus("再生失敗: " + String(payload.error), true);
      } else {
        setPlaybackStatus("再生を終了しました", false);
      }
    });
  }

  document.addEventListener("DOMContentLoaded", init);
})();
