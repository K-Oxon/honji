const PRESETS = [
  {
    id: "mazegaki",
    label: "交ぜ書き",
    text: [
      "# 記者会見の要旨",
      "",
      "データの改ざんや公文書の破きが発覚し、関係部署へのけん制と隠ぺい工作の有無が問われている。",
      "また、事実関係のわい曲や名誉き損についても慎重な検証が求められる。",
    ].join("\n"),
  },
  {
    id: "kakikae",
    label: "同音漢字の書きかえ",
    text: [
      "雑誌の編集にあたり、各地から車両や鉄道に関する古書を収集した。",
      "当初は広範な資料を絶賛する声もあったが、内容が希釈されたとの憶測も流れた。",
    ].join("\n"),
  },
  {
    id: "merger",
    label: "別字統合",
    text: [
      "法廷での弁護において、証言の矛盾を弁別する姿勢は重要だが、感情的な対立は決壊を招きかねない。",
      "なお、専門用語の注釈は欄外に示し、旧来の知恵を次の世代へ伝えたい。",
    ].join("\n"),
  },
  {
    id: "markdown",
    label: "Markdown 保護構文",
    text: [
      "# 校正対象と保護範囲",
      "",
      "本文中の改ざんや編集は検知されるが、`改ざん` のようなコード片や",
      "https://example.com/編集 や [改ざん][] の参照リンクは書き換えない。",
      "",
      "[改ざん]: https://example.com/kaizan",
      "",
      "<!-- honji-disable-next-line -->",
      "この行の改ざんは制御コメントにより保護される。",
      "",
      "> 引用文中の改ざんも既定では保護される。",
    ].join("\n"),
  },
];

const TIER_LABELS = {
  tier1: "交ぜ書き",
  tier2: "同音書きかえ",
  tier3: "別字統合",
};

const FIX_LABELS = {
  safe: "自動可",
  unsafe: "要注意",
  suggest: "提案のみ",
};

const els = {
  wasmLoading: document.getElementById("wasm-loading"),
  errorBanner: document.getElementById("error-banner"),
  errorTitle: document.getElementById("error-banner-title"),
  errorDetail: document.getElementById("error-banner-detail"),
  errorHint: document.getElementById("error-banner-hint"),

  profileButtons: Array.from(document.querySelectorAll("[data-profile]")),
  dirHorizontal: document.getElementById("dir-horizontal"),
  dirVertical: document.getElementById("dir-vertical"),

  presetsBtn: document.getElementById("presets-btn"),
  presetsMenu: document.getElementById("presets-menu"),
  settingsBtn: document.getElementById("settings-btn"),
  settingsPopover: document.getElementById("settings-popover"),
  glyphSelect: document.getElementById("glyph-select"),
  formatSelect: document.getElementById("format-select"),

  aboutBtn: document.getElementById("about-btn"),
  aboutDialog: document.getElementById("about-dialog"),
  aboutCloseBtn: document.getElementById("about-close-btn"),

  spread: document.getElementById("spread"),
  sourceInput: document.getElementById("source-input"),
  inputMetrics: document.getElementById("input-metrics"),
  clearBtn: document.getElementById("clear-btn"),

  diagnosticSummary: document.getElementById("diagnostic-summary"),
  copyFixedBtn: document.getElementById("copy-fixed-btn"),
  previewContainer: document.getElementById("preview-container"),
  proofView: document.getElementById("proof-view"),
  versionMeta: document.getElementById("version-meta"),

  diagPopover: document.getElementById("diag-popover"),
  diagPopBadge: document.getElementById("diag-pop-badge"),
  diagPopClose: document.getElementById("diag-pop-close"),
  diagPopCandidates: document.getElementById("diag-pop-candidates"),
  diagPopNote: document.getElementById("diag-pop-note"),
  diagPopRule: document.getElementById("diag-pop-rule"),
};

const state = {
  wasmModule: null,
  linter: null,
  profile: "purist",
  glyphProfile: els.glyphSelect.value,
  format: els.formatSelect.value,
  direction: "horizontal",
  activePresetId: PRESETS[0].id,
  selectedDiagIndex: null,
  lastDiagnostics: [],
  lastFixedText: "",
  isComposing: false,
  debounceTimer: null,
  copyFeedbackTimer: null,
};

function showBanner(title, detail, hint = "") {
  els.errorTitle.textContent = title;
  els.errorDetail.textContent = detail;
  if (hint) {
    els.errorHint.textContent = hint;
    els.errorHint.hidden = false;
  } else {
    els.errorHint.textContent = "";
    els.errorHint.hidden = true;
  }
  els.errorBanner.hidden = false;
}

function clearBanner() {
  els.errorBanner.hidden = true;
}

function disposeLinter() {
  if (state.linter) {
    try {
      state.linter.free();
    } catch {
      // Ignore teardown cleanup failures.
    }
    state.linter = null;
  }
}

function rebuildLinter() {
  if (!state.wasmModule) {
    return;
  }
  disposeLinter();
  const config = {
    schema_version: 1,
    profile: state.profile,
    glyph_profile: state.glyphProfile,
  };
  state.linter = new state.wasmModule.HonjiLinter(JSON.stringify(config));
}

function updateInputMetrics(text) {
  const chars = Array.from(text).length;
  els.inputMetrics.textContent = `${chars}字`;
}

function closeMenus() {
  els.presetsMenu.hidden = true;
  els.presetsBtn.setAttribute("aria-expanded", "false");
  els.settingsPopover.hidden = true;
  els.settingsBtn.setAttribute("aria-expanded", "false");
}

function closeDiagPopover() {
  state.selectedDiagIndex = null;
  els.diagPopover.hidden = true;
  for (const mark of els.proofView.querySelectorAll(".hl.is-selected")) {
    mark.classList.remove("is-selected");
  }
}

function positionDiagPopover(anchor) {
  const rect = anchor.getBoundingClientRect();
  const pop = els.diagPopover;
  pop.hidden = false;
  const popRect = pop.getBoundingClientRect();
  const margin = 12;

  let left = rect.left;
  if (left + popRect.width > window.innerWidth - margin) {
    left = Math.max(margin, window.innerWidth - popRect.width - margin);
  }
  left = Math.max(margin, left);

  let top = rect.bottom + 8;
  if (top + popRect.height > window.innerHeight - margin) {
    const above = rect.top - popRect.height - 8;
    top = above >= margin ? above : Math.max(margin, window.innerHeight - popRect.height - margin);
  }

  pop.style.left = `${Math.round(left)}px`;
  pop.style.top = `${Math.round(top)}px`;
}

function openDiagPopover(index, anchor) {
  const diag = state.lastDiagnostics[index];
  if (!diag || !anchor) {
    closeDiagPopover();
    return;
  }

  state.selectedDiagIndex = index;
  for (const mark of els.proofView.querySelectorAll(".hl")) {
    mark.classList.toggle("is-selected", Number(mark.dataset.diagIndex) === index);
  }

  const tierLabel = TIER_LABELS[diag.tier] ?? diag.tier;
  const fixLabel = FIX_LABELS[diag.fix] ?? diag.fix;
  els.diagPopBadge.textContent = `${tierLabel} · ${fixLabel}`;

  els.diagPopCandidates.replaceChildren();
  const pat = document.createElement("span");
  pat.className = "diag-pop-pattern";
  pat.textContent = diag.pattern;
  els.diagPopCandidates.appendChild(pat);

  const arrow = document.createElement("span");
  arrow.className = "diag-pop-arrow";
  arrow.textContent = "→";
  els.diagPopCandidates.appendChild(arrow);

  for (const suggestion of diag.suggestions) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "diag-candidate-btn";
    btn.title = "押すと原稿の該当箇所へ書き戻します";
    btn.addEventListener("click", () => {
      applySingleSuggestion(diag, suggestion.text);
    });

    const label = document.createElement("span");
    label.textContent = suggestion.text;
    btn.appendChild(label);

    const readingText = suggestion.reading ?? suggestion.readings?.[0];
    if (readingText) {
      const sub = document.createElement("span");
      sub.className = "diag-candidate-sub";
      sub.textContent = readingText;
      btn.appendChild(sub);
    }

    els.diagPopCandidates.appendChild(btn);
  }

  els.diagPopNote.textContent = diag.note || "解説メモはありません。";
  els.diagPopRule.textContent = diag.ruleId;

  positionDiagPopover(anchor);
}

function renderPresetsMenu() {
  els.presetsMenu.replaceChildren();
  for (const preset of PRESETS) {
    const item = document.createElement("button");
    item.type = "button";
    item.role = "menuitem";
    item.className = "menu-item";
    if (preset.id === state.activePresetId) {
      item.classList.add("is-active");
    }
    item.textContent = preset.label;
    item.addEventListener("click", () => {
      state.activePresetId = preset.id;
      els.sourceInput.value = preset.text;
      closeDiagPopover();
      closeMenus();
      renderPresetsMenu();
      runAnalysis();
    });
    els.presetsMenu.appendChild(item);
  }
}

function setProfile(profile) {
  state.profile = profile;
  for (const btn of els.profileButtons) {
    const active = btn.dataset.profile === profile;
    btn.classList.toggle("is-active", active);
    btn.setAttribute("aria-pressed", String(active));
  }
  closeDiagPopover();
  try {
    rebuildLinter();
    runAnalysis();
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    showBanner("厳格度の切り替えに失敗しました", message);
  }
}

function setDirection(dir) {
  state.direction = dir;
  const isHorizontal = dir === "horizontal";
  els.dirHorizontal.classList.toggle("is-active", isHorizontal);
  els.dirHorizontal.setAttribute("aria-pressed", String(isHorizontal));
  els.dirVertical.classList.toggle("is-active", !isHorizontal);
  els.dirVertical.setAttribute("aria-pressed", String(!isHorizontal));
  els.spread.setAttribute("data-direction", dir);
  els.previewContainer.setAttribute("data-direction", dir);
  closeDiagPopover();
}

function buildHighlightedMark(matchedSlice, diag, index) {
  const mark = document.createElement("mark");
  mark.className = `hl hl-${diag.tier}`;
  mark.dataset.diagIndex = String(index);
  mark.tabIndex = 0;

  const primary = diag.suggestions[0]?.text;
  const candidates = diag.suggestions.map((s) => s.text).join(" / ");
  mark.title = candidates ? `${diag.pattern} → ${candidates}` : diag.ruleId;

  if (primary && primary !== matchedSlice) {
    const ruby = document.createElement("ruby");
    ruby.className = "hl-ruby";

    const base = document.createElement("span");
    base.className = "hl-base";
    base.textContent = matchedSlice;

    const rt = document.createElement("rt");
    rt.className = "hl-rt";
    rt.textContent = diag.suggestions.length > 1 ? `${primary} 等` : primary;

    ruby.appendChild(base);
    ruby.appendChild(rt);
    mark.appendChild(ruby);
  } else {
    const base = document.createElement("span");
    base.className = "hl-base";
    base.textContent = matchedSlice;
    mark.appendChild(base);
  }

  mark.addEventListener("click", (event) => {
    event.stopPropagation();
    closeMenus();
    if (state.selectedDiagIndex === index && !els.diagPopover.hidden) {
      closeDiagPopover();
    } else {
      openDiagPopover(index, mark);
    }
  });

  mark.addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      event.stopPropagation();
      openDiagPopover(index, mark);
    }
  });

  return mark;
}

function renderProofView(text, diagnostics) {
  els.proofView.replaceChildren();
  if (!text) {
    const placeholder = document.createElement("span");
    placeholder.className = "proof-empty";
    placeholder.textContent = "文章を入力すると、ここに honji の適用結果が表示されます。";
    els.proofView.appendChild(placeholder);
    return;
  }

  const ordered = diagnostics
    .map((diag, index) => ({ diag, index }))
    .sort((a, b) => a.diag.startOffset - b.diag.startOffset);

  const frag = document.createDocumentFragment();
  let cursor = 0;

  for (const { diag, index } of ordered) {
    if (diag.startOffset > cursor) {
      frag.appendChild(document.createTextNode(text.slice(cursor, diag.startOffset)));
    }
    const matchedSlice = text.slice(diag.startOffset, diag.endOffset);
    frag.appendChild(buildHighlightedMark(matchedSlice, diag, index));
    cursor = Math.max(cursor, diag.endOffset);
  }

  if (cursor < text.length) {
    frag.appendChild(document.createTextNode(text.slice(cursor)));
  }

  els.proofView.appendChild(frag);
}

function applySingleSuggestion(diag, replacement) {
  const current = els.sourceInput.value;
  if (diag.startOffset > diag.endOffset || diag.endOffset > current.length) {
    closeDiagPopover();
    return;
  }
  els.sourceInput.value =
    current.slice(0, diag.startOffset) + replacement + current.slice(diag.endOffset);
  state.activePresetId = null;
  closeDiagPopover();
  renderPresetsMenu();
  runAnalysis();
}

function buildAppliedText(text, diagnostics) {
  if (diagnostics.length === 0) {
    return text;
  }
  const ordered = diagnostics
    .slice()
    .sort((a, b) => a.startOffset - b.startOffset);

  let out = "";
  let cursor = 0;
  for (const diag of ordered) {
    if (diag.startOffset < cursor || diag.endOffset > text.length) {
      continue;
    }
    const replacement = diag.suggestions[0]?.text;
    if (!replacement) {
      continue;
    }
    out += text.slice(cursor, diag.startOffset);
    out += replacement;
    cursor = diag.endOffset;
  }
  out += text.slice(cursor);
  return out;
}

function runAnalysis() {
  const text = els.sourceInput.value;
  updateInputMetrics(text);

  if (!state.linter) {
    renderProofView(text, []);
    state.lastFixedText = text;
    els.diagnosticSummary.textContent = "待機中";
    els.copyFixedBtn.disabled = text.length === 0;
    return;
  }

  try {
    clearBanner();
    const options = {
      format: state.format,
      flavor: "gfm",
    };

    const diagnostics = state.linter.check(text, options);
    const appliedText = buildAppliedText(text, diagnostics);

    state.lastDiagnostics = diagnostics;
    state.lastFixedText = appliedText;

    renderProofView(text, diagnostics);

    els.diagnosticSummary.textContent =
      diagnostics.length === 0 ? "指摘なし" : `${diagnostics.length}件`;

    els.copyFixedBtn.disabled = appliedText.length === 0;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    showBanner("解析中に支障が生じました", message);
    els.diagnosticSummary.textContent = "解析失敗";
  }
}

function scheduleAnalysis() {
  if (state.debounceTimer) {
    window.clearTimeout(state.debounceTimer);
  }
  state.debounceTimer = window.setTimeout(() => {
    state.debounceTimer = null;
    runAnalysis();
  }, 60);
}

function copyWithExecCommand(text) {
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.top = "-9999px";
  textarea.style.left = "-9999px";
  textarea.style.opacity = "0";
  textarea.style.pointerEvents = "none";
  document.body.appendChild(textarea);

  const prevFocus = document.activeElement;
  try {
    textarea.focus();
    textarea.select();
    textarea.setSelectionRange(0, text.length);
    return document.execCommand("copy");
  } finally {
    document.body.removeChild(textarea);
    if (prevFocus && typeof prevFocus.focus === "function") {
      prevFocus.focus({ preventScroll: true });
    }
  }
}

async function copyFixedText() {
  if (!state.lastFixedText) {
    return;
  }

  let copied = false;
  if (navigator.clipboard && typeof navigator.clipboard.writeText === "function" && window.isSecureContext) {
    try {
      await navigator.clipboard.writeText(state.lastFixedText);
      copied = true;
    } catch {
      copied = false;
    }
  }

  if (!copied) {
    try {
      copied = copyWithExecCommand(state.lastFixedText);
    } catch {
      copied = false;
    }
  }

  if (copied) {
    clearBanner();
    els.copyFixedBtn.classList.add("is-copied");
    els.copyFixedBtn.setAttribute("title", "コピーしました");
    if (state.copyFeedbackTimer) {
      window.clearTimeout(state.copyFeedbackTimer);
    }
    state.copyFeedbackTimer = window.setTimeout(() => {
      state.copyFeedbackTimer = null;
      els.copyFixedBtn.classList.remove("is-copied");
      els.copyFixedBtn.setAttribute("title", "修正後の文章をコピー");
    }, 1400);
  } else {
    showBanner("コピーに失敗しました", "クリップボードへの書き込み権限を確認してください。");
  }
}

function bindEvents() {
  els.sourceInput.addEventListener("compositionstart", () => {
    state.isComposing = true;
  });

  els.sourceInput.addEventListener("compositionend", () => {
    state.isComposing = false;
    closeDiagPopover();
    runAnalysis();
  });

  els.sourceInput.addEventListener("input", () => {
    state.activePresetId = null;
    closeDiagPopover();
    renderPresetsMenu();
    updateInputMetrics(els.sourceInput.value);
    if (!state.isComposing) {
      scheduleAnalysis();
    }
  });

  els.clearBtn.addEventListener("click", () => {
    els.sourceInput.value = "";
    state.activePresetId = null;
    closeDiagPopover();
    renderPresetsMenu();
    runAnalysis();
    els.sourceInput.focus();
  });

  for (const btn of els.profileButtons) {
    btn.addEventListener("click", () => {
      const profile = btn.dataset.profile;
      if (profile && profile !== state.profile) {
        setProfile(profile);
      }
    });
  }

  els.dirHorizontal.addEventListener("click", () => setDirection("horizontal"));
  els.dirVertical.addEventListener("click", () => setDirection("vertical"));

  els.presetsBtn.addEventListener("click", (event) => {
    event.stopPropagation();
    const opening = els.presetsMenu.hidden;
    closeMenus();
    closeDiagPopover();
    els.presetsMenu.hidden = !opening;
    els.presetsBtn.setAttribute("aria-expanded", String(opening));
  });

  els.settingsBtn.addEventListener("click", (event) => {
    event.stopPropagation();
    const opening = els.settingsPopover.hidden;
    closeMenus();
    closeDiagPopover();
    els.settingsPopover.hidden = !opening;
    els.settingsBtn.setAttribute("aria-expanded", String(opening));
  });

  els.presetsMenu.addEventListener("click", (event) => event.stopPropagation());
  els.settingsPopover.addEventListener("click", (event) => event.stopPropagation());
  els.diagPopover.addEventListener("click", (event) => event.stopPropagation());

  els.glyphSelect.addEventListener("change", () => {
    state.glyphProfile = els.glyphSelect.value;
    closeDiagPopover();
    try {
      rebuildLinter();
      runAnalysis();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showBanner("字体の切り替えに失敗しました", message);
    }
  });

  els.formatSelect.addEventListener("change", () => {
    state.format = els.formatSelect.value;
    closeDiagPopover();
    runAnalysis();
  });

  els.copyFixedBtn.addEventListener("click", copyFixedText);
  els.diagPopClose.addEventListener("click", closeDiagPopover);

  els.aboutBtn.addEventListener("click", () => {
    closeMenus();
    closeDiagPopover();
    if (typeof els.aboutDialog.showModal === "function") {
      els.aboutDialog.showModal();
    }
  });
  els.aboutCloseBtn.addEventListener("click", () => els.aboutDialog.close());
  els.aboutDialog.addEventListener("click", (event) => {
    if (event.target === els.aboutDialog) {
      els.aboutDialog.close();
    }
  });

  document.addEventListener("click", () => {
    closeMenus();
    closeDiagPopover();
  });

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      closeMenus();
      closeDiagPopover();
    }
  });

  els.previewContainer.addEventListener("scroll", closeDiagPopover, { passive: true });
  window.addEventListener("resize", closeDiagPopover, { passive: true });
  window.addEventListener("pagehide", disposeLinter);
}

async function initWasm() {
  renderPresetsMenu();
  els.sourceInput.value = PRESETS[0].text;
  updateInputMetrics(els.sourceInput.value);
  setDirection("horizontal");
  bindEvents();

  if (window.location.protocol === "file:") {
    els.wasmLoading.hidden = true;
    showBanner(
      "file:// からは WebAssembly を読み込めません",
      "ブラウザの制限により file:// 経由では読み込みが遮断されます。HTTP 経由で開いてください。",
      "python3 -m http.server 8080 --directory packages/web-playground"
    );
    runAnalysis();
    return;
  }

  try {
    const wasm = await import("./pkg/honji_wasm.js");
    await wasm.default();

    state.wasmModule = wasm;
    rebuildLinter();

    const version = wasm.HonjiLinter.version();
    const ruleCount = state.linter.rules().length;
    els.wasmLoading.hidden = true;
    els.versionMeta.textContent = `v${version.toolVersion} · 辞書 ${version.dictionaryVersion} · ${ruleCount} 規則`;
    clearBanner();
    runAnalysis();
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    els.wasmLoading.hidden = true;
    showBanner(
      "WebAssembly モジュール（./pkg/honji_wasm.js）を読み込めませんでした",
      `先に honji-wasm を構築してから HTTP 経由で開いてください。（${detail}）`,
      [
        "(cd crates/honji-wasm && wasm-pack build --target web --out-dir ../../packages/web-playground/pkg --no-default-features)",
        "python3 -m http.server 8080 --directory packages/web-playground",
      ].join("\n")
    );
    runAnalysis();
  }
}

initWasm();
