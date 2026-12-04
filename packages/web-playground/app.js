const PRESETS = [
  {
    id: "mazegaki",
    label: "交ぜ書き（第一層）",
    text: [
      "# 記者会見の要旨",
      "",
      "データの改ざんや公文書の破きが発覚し、関係部署へのけん制と隠ぺい工作の有無が問われている。",
      "また、事実関係のわい曲や名誉き損についても慎重な検証が求められる。",
    ].join("\n"),
  },
  {
    id: "kakikae",
    label: "同音漢字の書き換え（第二層）",
    text: [
      "雑誌の編集にあたり、各地から車両や鉄道に関する古書を収集した。",
      "当初は広範な資料を絶賛する声もあったが、内容が希釈されたとの憶測も流れた。",
    ].join("\n"),
  },
  {
    id: "merger",
    label: "別字統合（第三層）",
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
      "<!-- honji-disable-next-line -->",
      "この行の改ざんは制御コメントにより保護される。",
      "",
      "> 引用文中の改ざんも既定では保護される。",
    ].join("\n"),
  },
];

const TIER_LABELS = {
  tier1: "第一層",
  tier2: "第二層",
  tier3: "第三層",
};

const ORIGIN_LABELS = {
  joyo2010: "交ぜ書き・常用外",
  hyogai: "表外漢字",
  kakikae1956: "一九五六年書き換え",
  toyo_merger_multi: "当用漢字・多対一統合",
  toyo_merger_1to1: "当用漢字・一対一統合",
  custom: "追加辞書",
};

const FIX_LABELS = {
  safe: "自動可",
  unsafe: "要注意",
  suggest: "提案のみ",
};

const els = {
  statusPill: document.getElementById("wasm-status"),
  statusText: document.getElementById("wasm-status-text"),
  errorBanner: document.getElementById("error-banner"),
  errorTitle: document.getElementById("error-banner-title"),
  errorDetail: document.getElementById("error-banner-detail"),
  errorHint: document.getElementById("error-banner-hint"),

  profileSelect: document.getElementById("profile-select"),
  glyphSelect: document.getElementById("glyph-select"),
  formatSelect: document.getElementById("format-select"),
  unsafeFixesToggle: document.getElementById("unsafe-fixes-toggle"),
  presetButtons: document.getElementById("preset-buttons"),

  sourceInput: document.getElementById("source-input"),
  inputMetrics: document.getElementById("input-metrics"),
  clearBtn: document.getElementById("clear-btn"),

  diagnosticSummary: document.getElementById("diagnostic-summary"),
  tabProof: document.getElementById("tab-proof"),
  tabFixed: document.getElementById("tab-fixed"),
  dirHorizontal: document.getElementById("dir-horizontal"),
  dirVertical: document.getElementById("dir-vertical"),
  copyFixedBtn: document.getElementById("copy-fixed-btn"),
  applyToInputBtn: document.getElementById("apply-to-input-btn"),
  previewContainer: document.getElementById("preview-container"),
  proofView: document.getElementById("proof-view"),
  fixedView: document.getElementById("fixed-view"),
  fixedFooter: document.getElementById("fixed-footer"),
  fixedFooterText: document.getElementById("fixed-footer-text"),

  marginaliaCount: document.getElementById("marginalia-count"),
  diagnosticsList: document.getElementById("diagnostics-list"),
};

const state = {
  wasmModule: null,
  linter: null,
  profile: els.profileSelect.value,
  glyphProfile: els.glyphSelect.value,
  format: els.formatSelect.value,
  unsafeFixes: els.unsafeFixesToggle.checked,
  viewMode: "proof",
  direction: "horizontal",
  activePresetId: PRESETS[0].id,
  selectedDiagIndex: null,
  lastDiagnostics: [],
  lastFixedText: "",
  isComposing: false,
  debounceTimer: null,
};

function setStatus(kind, text) {
  els.statusPill.classList.remove("status-loading", "status-ready", "status-error");
  els.statusPill.classList.add(`status-${kind}`);
  els.statusText.textContent = text;
}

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
      // Ignore double-free during page teardown.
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
  const lines = text.length === 0 ? 0 : text.split(/\r\n|\r|\n/).length;
  els.inputMetrics.textContent = `${lines} 行 · ${chars} 字`;
}

function renderPresets() {
  els.presetButtons.replaceChildren();
  for (const preset of PRESETS) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "preset-btn";
    if (preset.id === state.activePresetId) {
      btn.classList.add("is-active");
    }
    btn.textContent = preset.label;
    btn.addEventListener("click", () => {
      state.activePresetId = preset.id;
      els.sourceInput.value = preset.text;
      renderPresets();
      runAnalysis();
    });
    els.presetButtons.appendChild(btn);
  }
}

function setViewMode(mode) {
  state.viewMode = mode;
  const isProof = mode === "proof";
  els.tabProof.classList.toggle("is-active", isProof);
  els.tabProof.setAttribute("aria-selected", String(isProof));
  els.tabFixed.classList.toggle("is-active", !isProof);
  els.tabFixed.setAttribute("aria-selected", String(!isProof));

  els.proofView.hidden = !isProof;
  els.fixedView.hidden = isProof;
  els.fixedFooter.hidden = isProof || !state.linter;
}

function setDirection(dir) {
  state.direction = dir;
  const isHorizontal = dir === "horizontal";
  els.dirHorizontal.classList.toggle("is-active", isHorizontal);
  els.dirHorizontal.setAttribute("aria-pressed", String(isHorizontal));
  els.dirVertical.classList.toggle("is-active", !isHorizontal);
  els.dirVertical.setAttribute("aria-pressed", String(!isHorizontal));
  els.previewContainer.setAttribute("data-direction", dir);
}

function selectDiagnostic(index, scrollToCard = false) {
  state.selectedDiagIndex = index;

  for (const mark of els.proofView.querySelectorAll(".hl")) {
    const idx = Number(mark.dataset.diagIndex);
    mark.classList.toggle("is-selected", idx === index);
  }

  for (const card of els.diagnosticsList.querySelectorAll(".diag-card")) {
    const idx = Number(card.dataset.diagIndex);
    const active = idx === index;
    card.classList.toggle("is-selected", active);
    if (active && scrollToCard) {
      card.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }
}

function renderProofView(text, diagnostics) {
  els.proofView.replaceChildren();
  if (!text) {
    const placeholder = document.createElement("span");
    placeholder.className = "proof-empty";
    placeholder.textContent = "左の欄へ文章を入力すると、ここに朱入れ結果が表示されます。";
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
    const mark = document.createElement("mark");
    mark.className = `hl hl-${diag.tier}`;
    if (state.selectedDiagIndex === index) {
      mark.classList.add("is-selected");
    }
    mark.dataset.diagIndex = String(index);
    const matchedSlice = text.slice(diag.startOffset, diag.endOffset);
    mark.textContent = matchedSlice;

    const candidates = diag.suggestions.map((s) => s.text).join(" / ");
    mark.title = candidates ? `${diag.pattern} → ${candidates}` : diag.ruleId;
    mark.tabIndex = 0;
    mark.addEventListener("click", () => selectDiagnostic(index, true));
    mark.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        selectDiagnostic(index, true);
      }
    });

    frag.appendChild(mark);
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
    return;
  }
  const updated =
    current.slice(0, diag.startOffset) + replacement + current.slice(diag.endOffset);
  els.sourceInput.value = updated;
  state.activePresetId = null;
  renderPresets();
  runAnalysis();
}

function renderDiagnosticsList(diagnostics) {
  els.diagnosticsList.replaceChildren();
  els.marginaliaCount.textContent = `${diagnostics.length} 件`;

  if (diagnostics.length === 0) {
    const empty = document.createElement("div");
    empty.className = "diag-empty";
    empty.textContent =
      state.profile === "conservative"
        ? "現在の設定では指摘はありません。厳格度を「標準」や「厳格」へ切り替えると対象が広がります。"
        : "現在の設定では、この文章に対する指摘はありません。";
    els.diagnosticsList.appendChild(empty);
    return;
  }

  const frag = document.createDocumentFragment();
  diagnostics.forEach((diag, index) => {
    const card = document.createElement("article");
    card.className = `diag-card diag-${diag.tier}`;
    if (state.selectedDiagIndex === index) {
      card.classList.add("is-selected");
    }
    card.dataset.diagIndex = String(index);

    const top = document.createElement("div");
    top.className = "diag-card-top";

    const badges = document.createElement("div");
    badges.className = "diag-badges";

    const tierBadge = document.createElement("span");
    tierBadge.className = `badge badge-${diag.tier}`;
    tierBadge.textContent = TIER_LABELS[diag.tier] ?? diag.tier;
    badges.appendChild(tierBadge);

    const originBadge = document.createElement("span");
    originBadge.className = "badge badge-neutral";
    originBadge.textContent = ORIGIN_LABELS[diag.origin] ?? diag.origin;
    badges.appendChild(originBadge);

    const fixBadge = document.createElement("span");
    fixBadge.className = diag.fix === "safe" ? "badge badge-safe" : "badge badge-neutral";
    fixBadge.textContent = FIX_LABELS[diag.fix] ?? diag.fix;
    badges.appendChild(fixBadge);

    const posBtn = document.createElement("button");
    posBtn.type = "button";
    posBtn.className = "diag-pos-btn";
    posBtn.textContent = `${diag.startLine + 1}:${diag.startColumn + 1}`;
    posBtn.title = "紙面の該当箇所を強調";
    posBtn.addEventListener("click", () => {
      setViewMode("proof");
      selectDiagnostic(index, false);
      const targetMark = els.proofView.querySelector(`.hl[data-diag-index="${index}"]`);
      if (targetMark) {
        targetMark.scrollIntoView({ behavior: "smooth", block: "center", inline: "center" });
      }
    });

    top.appendChild(badges);
    top.appendChild(posBtn);
    card.appendChild(top);

    const transform = document.createElement("div");
    transform.className = "diag-transform";

    const pat = document.createElement("span");
    pat.className = "diag-pattern";
    pat.textContent = diag.pattern;
    transform.appendChild(pat);

    const arrow = document.createElement("span");
    arrow.className = "diag-arrow";
    arrow.textContent = "→";
    transform.appendChild(arrow);

    const sugWrap = document.createElement("div");
    sugWrap.className = "diag-suggestions";

    for (const suggestion of diag.suggestions) {
      const pill = document.createElement("button");
      pill.type = "button";
      pill.className = "suggestion-pill";
      pill.title = "押すと原稿の該当箇所をこの表記へ書き戻します";
      pill.addEventListener("click", () => applySingleSuggestion(diag, suggestion.text));

      const mainText = document.createElement("span");
      mainText.textContent = suggestion.text;
      pill.appendChild(mainText);

      const readingText = suggestion.reading ?? suggestion.readings?.[0];
      if (readingText) {
        const reading = document.createElement("span");
        reading.className = "suggestion-reading";
        reading.textContent = `(${readingText})`;
        pill.appendChild(reading);
      }

      if (suggestion.gloss) {
        const gloss = document.createElement("span");
        gloss.className = "suggestion-gloss";
        gloss.textContent = `〔${suggestion.gloss}〕`;
        pill.appendChild(gloss);
      }

      sugWrap.appendChild(pill);
    }

    transform.appendChild(sugWrap);
    card.appendChild(transform);

    if (diag.note) {
      const note = document.createElement("p");
      note.className = "diag-note";
      note.textContent = diag.note;
      card.appendChild(note);
    }

    const meta = document.createElement("div");
    meta.className = "diag-meta-line";
    meta.textContent = `rule: ${diag.ruleId}`;
    card.appendChild(meta);

    frag.appendChild(card);
  });

  els.diagnosticsList.appendChild(frag);
}

function runAnalysis() {
  const text = els.sourceInput.value;
  updateInputMetrics(text);

  if (!state.linter) {
    renderProofView(text, []);
    els.fixedView.textContent = text;
    state.lastFixedText = text;
    els.diagnosticSummary.textContent = "解析器未接続";
    renderDiagnosticsList([]);
    return;
  }

  try {
    clearBanner();
    const options = {
      format: state.format,
      flavor: "gfm",
    };

    const diagnostics = state.linter.check(text, options);
    const fixResult = state.linter.fix(text, options, state.unsafeFixes);

    state.lastDiagnostics = diagnostics;
    state.lastFixedText = fixResult.text;
    if (
      state.selectedDiagIndex !== null &&
      state.selectedDiagIndex >= diagnostics.length
    ) {
      state.selectedDiagIndex = null;
    }

    renderProofView(text, diagnostics);
    els.fixedView.textContent = fixResult.text;
    els.fixedView.classList.toggle("proof-empty", fixResult.text.length === 0);

    const summaryParts = [];
    summaryParts.push(
      diagnostics.length > 0 ? `${diagnostics.length} 件の指摘` : "指摘なし"
    );
    if (fixResult.editsApplied > 0) {
      summaryParts.push(`${fixResult.editsApplied} 箇所を自動適用`);
    }
    els.diagnosticSummary.textContent = summaryParts.join(" · ");

    const remainingCount = fixResult.remainingDiagnostics.length;
    els.fixedFooterText.textContent =
      remainingCount > 0
        ? `適用済み ${fixResult.editsApplied} 箇所 · 手動確認を要する残余 ${remainingCount} 件`
        : `適用済み ${fixResult.editsApplied} 箇所 · 残余なし`;
    els.fixedFooter.hidden = state.viewMode !== "fixed";

    els.copyFixedBtn.disabled = fixResult.text.length === 0;
    els.applyToInputBtn.disabled = fixResult.editsApplied === 0;

    renderDiagnosticsList(diagnostics);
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

async function copyFixedText() {
  if (!state.lastFixedText) {
    return;
  }
  const originalLabel = "結果を複写";
  try {
    await navigator.clipboard.writeText(state.lastFixedText);
    els.copyFixedBtn.textContent = "複写済み";
  } catch {
    els.copyFixedBtn.textContent = "複写失敗";
  }
  window.setTimeout(() => {
    els.copyFixedBtn.textContent = originalLabel;
  }, 1500);
}

function bindEvents() {
  els.sourceInput.addEventListener("compositionstart", () => {
    state.isComposing = true;
  });

  els.sourceInput.addEventListener("compositionend", () => {
    state.isComposing = false;
    runAnalysis();
  });

  els.sourceInput.addEventListener("input", () => {
    state.activePresetId = null;
    renderPresets();
    updateInputMetrics(els.sourceInput.value);
    if (!state.isComposing) {
      scheduleAnalysis();
    }
  });

  els.clearBtn.addEventListener("click", () => {
    els.sourceInput.value = "";
    state.activePresetId = null;
    state.selectedDiagIndex = null;
    renderPresets();
    runAnalysis();
    els.sourceInput.focus();
  });

  els.profileSelect.addEventListener("change", () => {
    state.profile = els.profileSelect.value;
    state.selectedDiagIndex = null;
    try {
      rebuildLinter();
      runAnalysis();
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      showBanner("設定の切り替えに失敗しました", message);
    }
  });

  els.glyphSelect.addEventListener("change", () => {
    state.glyphProfile = els.glyphSelect.value;
    state.selectedDiagIndex = null;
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
    state.selectedDiagIndex = null;
    runAnalysis();
  });

  els.unsafeFixesToggle.addEventListener("change", () => {
    state.unsafeFixes = els.unsafeFixesToggle.checked;
    runAnalysis();
  });

  els.tabProof.addEventListener("click", () => setViewMode("proof"));
  els.tabFixed.addEventListener("click", () => setViewMode("fixed"));
  els.dirHorizontal.addEventListener("click", () => setDirection("horizontal"));
  els.dirVertical.addEventListener("click", () => setDirection("vertical"));

  els.copyFixedBtn.addEventListener("click", copyFixedText);

  els.applyToInputBtn.addEventListener("click", () => {
    if (!state.lastFixedText || state.lastFixedText === els.sourceInput.value) {
      return;
    }
    els.sourceInput.value = state.lastFixedText;
    state.activePresetId = null;
    state.selectedDiagIndex = null;
    renderPresets();
    runAnalysis();
  });

  window.addEventListener("pagehide", disposeLinter);
}

async function initWasm() {
  renderPresets();
  els.sourceInput.value = PRESETS[0].text;
  updateInputMetrics(els.sourceInput.value);
  setViewMode("proof");
  setDirection("horizontal");
  bindEvents();

  if (window.location.protocol === "file:") {
    setStatus("error", "HTTP 配信が必要です");
    showBanner(
      "file:// からは WebAssembly を読み込めません",
      "ブラウザの制限により、file:// 経由では ES モジュールと .wasm の読み込みが遮断されます。手元の HTTP サーバー経由で開いてください。",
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
    setStatus(
      "ready",
      `稼働中 · v${version.toolVersion} · 辞書 ${version.dictionaryVersion} · ${ruleCount} 規則`
    );
    clearBanner();
    runAnalysis();
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    setStatus("error", "WASM 未構築または読込失敗");
    showBanner(
      "WebAssembly モジュール（./pkg/honji_wasm.js）を読み込めませんでした",
      `手元で試用するには、先に honji-wasm を組み立ててからこの画面を HTTP 経由で開いてください。（詳細: ${detail}）`,
      [
        "wasm-pack build crates/honji-wasm --target web --out-dir ../../packages/web-playground/pkg",
        "python3 -m http.server 8080 --directory packages/web-playground",
      ].join("\n")
    );
    runAnalysis();
  }
}

initWasm();
