import {
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  isTauriRuntime,
  parseApiError,
  vasnApi,
  type VasnApiError,
} from "../api/transport";
import type { EncodingRule, PaletteId, ProtocolEntryDto } from "../api/types";
import { useI18n } from "../i18n";
import type { ThemeMode } from "./MenuBar";

export type SettingsSectionId = "appearance" | "storage" | "builtin" | "custom";

interface SettingsModalProps {
  open: boolean;
  initialSection?: SettingsSectionId;
  userDir: string | null;
  protocolsDir: string | null;
  streamsDir: string | null;
  defaultStreamsDir: string | null;
  profilesDir: string | null;
  defaultProfilesDir: string | null;
  protocols: ProtocolEntryDto[];
  lastAsnDir: string | null;
  theme: ThemeMode;
  palette: PaletteId;
  onClose: () => void;
  onSetTheme: (theme: ThemeMode) => void;
  onSetPalette: (palette: PaletteId) => void;
  onUpdateStreamsDir: (nextDir: string | null) => Promise<void>;
  onUpdateProfilesDir: (nextDir: string | null) => Promise<void>;
  onProtocolsChanged: () => Promise<void>;
  onRememberAsnDir: (dir: string | null | undefined) => void;
}

const PALETTE_OPTIONS: Array<{
  id: PaletteId;
  titleKey:
    | "settings.paletteNordicTitle"
    | "settings.paletteWarmTitle"
    | "settings.paletteSwissTitle";
  descKey:
    | "settings.paletteNordicDesc"
    | "settings.paletteWarmDesc"
    | "settings.paletteSwissDesc";
  swatches: [string, string, string, string];
}> = [
  {
    id: "nordic",
    titleKey: "settings.paletteNordicTitle",
    descKey: "settings.paletteNordicDesc",
    swatches: ["#F4F6F8", "#181D24", "#3E5D7A", "#55807C"],
  },
  {
    id: "warm",
    titleKey: "settings.paletteWarmTitle",
    descKey: "settings.paletteWarmDesc",
    swatches: ["#FAF9F6", "#1B1B1A", "#4A6678", "#5C8671"],
  },
  {
    id: "swiss",
    titleKey: "settings.paletteSwissTitle",
    descKey: "settings.paletteSwissDesc",
    swatches: ["#FFFFFF", "#151619", "#272A30", "#5C748C"],
  },
];

interface WindowRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

type ResizeDir = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";

const MIN_W = 620;
const MIN_H = 420;
const DEFAULT_W = 800;
const DEFAULT_H = 540;
const VIEWPORT_MARGIN = 16;

function computeCenteredRect(): WindowRect {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const w = Math.max(MIN_W, Math.min(DEFAULT_W, vw - VIEWPORT_MARGIN * 2));
  const h = Math.max(MIN_H, Math.min(DEFAULT_H, vh - VIEWPORT_MARGIN * 2));
  return {
    x: Math.max(VIEWPORT_MARGIN, Math.round((vw - w) / 2)),
    y: Math.max(VIEWPORT_MARGIN, Math.round((vh - h) / 2)),
    w,
    h,
  };
}

function clampRect(r: WindowRect): WindowRect {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const maxW = Math.max(MIN_W, vw - VIEWPORT_MARGIN * 2);
  const maxH = Math.max(MIN_H, vh - VIEWPORT_MARGIN * 2);
  const w = Math.max(MIN_W, Math.min(r.w, maxW));
  const h = Math.max(MIN_H, Math.min(r.h, maxH));
  const x = Math.max(VIEWPORT_MARGIN, Math.min(r.x, vw - w - VIEWPORT_MARGIN));
  const y = Math.max(VIEWPORT_MARGIN, Math.min(r.y, vh - h - VIEWPORT_MARGIN));
  return { x, y, w, h };
}

export function SettingsModal({
  open,
  initialSection = "appearance",
  userDir,
  protocolsDir,
  streamsDir,
  defaultStreamsDir,
  profilesDir,
  defaultProfilesDir,
  protocols,
  lastAsnDir,
  theme,
  palette,
  onClose,
  onSetTheme,
  onSetPalette,
  onUpdateStreamsDir,
  onUpdateProfilesDir,
  onProtocolsChanged,
  onRememberAsnDir,
}: SettingsModalProps) {
  const { locale, setLocale, t } = useI18n();

  // Active left-tree node & group collapse state
  const [activeSection, setActiveSection] =
    useState<SettingsSectionId>(initialSection);
  const [expandedGroups, setExpandedGroups] = useState<{
    general: boolean;
    protocols: boolean;
  }>({ general: true, protocols: true });

  // Floating window geometry (drag + 8-way resize + maximize/restore)
  const [rect, setRect] = useState<WindowRect>(computeCenteredRect);
  const [maximized, setMaximized] = useState(false);
  const preMaxRectRef = useRef<WindowRect | null>(null);
  const interactionRef = useRef<
    | {
        kind: "drag";
        startX: number;
        startY: number;
        orig: WindowRect;
      }
    | {
        kind: "resize";
        dir: ResizeDir;
        startX: number;
        startY: number;
        orig: WindowRect;
      }
    | null
  >(null);

  // Custom streams & profiles dir drafts
  const [streamsDraft, setStreamsDraft] = useState<string>(
    streamsDir || defaultStreamsDir || "",
  );
  const [profilesDraft, setProfilesDraft] = useState<string>(
    profilesDir || defaultProfilesDir || "",
  );

  // Custom protocol form state
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [ruleChoice, setRuleChoice] = useState<"auto" | EncodingRule>("auto");
  const [defaultRoot, setDefaultRoot] = useState("");
  const [selectedPaths, setSelectedPaths] = useState<string[]>([]);
  const [manualPathsText, setManualPathsText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<VasnApiError | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  // Sync initialSection and recenter cleanly when opened
  useEffect(() => {
    if (open) {
      setActiveSection(initialSection);
      setMaximized(false);
      setRect(computeCenteredRect());
      setStreamsDraft(streamsDir || defaultStreamsDir || "");
      setProfilesDraft(profilesDir || defaultProfilesDir || "");
      setError(null);
      setNotice(null);
    }
  }, [
    open,
    initialSection,
    streamsDir,
    defaultStreamsDir,
    profilesDir,
    defaultProfilesDir,
  ]);

  // Close on Escape & clamp on viewport resize
  useEffect(() => {
    if (!open) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    }
    function onWinResize() {
      setRect((prev) => clampRect(prev));
    }
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onWinResize);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onWinResize);
    };
  }, [open, onClose]);

  const handleToggleMaximize = useCallback(() => {
    if (maximized) {
      setMaximized(false);
      if (preMaxRectRef.current) {
        setRect(clampRect(preMaxRectRef.current));
      }
    } else {
      preMaxRectRef.current = rect;
      setMaximized(true);
    }
  }, [maximized, rect]);

  const handleHeaderPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || maximized) return;
      if ((e.target as HTMLElement).closest("button")) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      interactionRef.current = {
        kind: "drag",
        startX: e.clientX,
        startY: e.clientY,
        orig: rect,
      };
    },
    [maximized, rect],
  );

  const handleHeaderPointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const act = interactionRef.current;
      if (!act || act.kind !== "drag") return;
      const dx = e.clientX - act.startX;
      const dy = e.clientY - act.startY;
      setRect(
        clampRect({
          x: act.orig.x + dx,
          y: act.orig.y + dy,
          w: act.orig.w,
          h: act.orig.h,
        }),
      );
    },
    [],
  );

  const handleHeaderPointerUp = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (interactionRef.current?.kind === "drag") {
        interactionRef.current = null;
        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
      }
    },
    [],
  );

  const startResize = useCallback(
    (dir: ResizeDir) => (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || maximized) return;
      e.preventDefault();
      e.stopPropagation();
      e.currentTarget.setPointerCapture(e.pointerId);
      interactionRef.current = {
        kind: "resize",
        dir,
        startX: e.clientX,
        startY: e.clientY,
        orig: rect,
      };
    },
    [maximized, rect],
  );

  const moveResize = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
    const act = interactionRef.current;
    if (!act || act.kind !== "resize") return;
    const dx = e.clientX - act.startX;
    const dy = e.clientY - act.startY;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    let { x, y, w, h } = act.orig;

    if (act.dir.includes("e")) {
      w = Math.max(MIN_W, Math.min(act.orig.w + dx, vw - x - VIEWPORT_MARGIN));
    }
    if (act.dir.includes("s")) {
      h = Math.max(MIN_H, Math.min(act.orig.h + dy, vh - y - VIEWPORT_MARGIN));
    }
    if (act.dir.includes("w")) {
      const right = act.orig.x + act.orig.w;
      const nextX = Math.max(VIEWPORT_MARGIN, Math.min(act.orig.x + dx, right - MIN_W));
      x = nextX;
      w = right - nextX;
    }
    if (act.dir.includes("n")) {
      const bottom = act.orig.y + act.orig.h;
      const nextY = Math.max(VIEWPORT_MARGIN, Math.min(act.orig.y + dy, bottom - MIN_H));
      y = nextY;
      h = bottom - nextY;
    }
    setRect({ x, y, w, h });
  }, []);

  const endResize = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
    if (interactionRef.current?.kind === "resize") {
      interactionRef.current = null;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    }
  }, []);

  if (!open) return null;

  const builtins = protocols.filter((p) => p.sourceKind === "builtin");
  const customs = protocols.filter((p) => p.sourceKind === "custom");

  function effectivePaths(): string[] {
    if (isTauriRuntime()) return selectedPaths;
    const fromText = manualPathsText
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    return Array.from(new Set([...selectedPaths, ...fromText]));
  }

  async function handleCopyText(key: string, val: string) {
    try {
      await navigator.clipboard.writeText(val);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey(null), 1300);
    } catch {
      // ignore if clipboard blocked
    }
  }

  async function handlePickAsnFiles() {
    setError(null);
    if (!isTauriRuntime()) return;
    try {
      const picked = await vasnApi.pickAsnFiles({
        defaultDir: lastAsnDir || undefined,
      });
      if (picked.paths.length > 0) {
        if (picked.parentDir) onRememberAsnDir(picked.parentDir);
        setSelectedPaths((prev) => Array.from(new Set([...prev, ...picked.paths])));
        if (!name.trim() && picked.paths.length > 0) {
          const first = picked.paths[0].replace(/\\/g, "/");
          const base = first
            .slice(first.lastIndexOf("/") + 1)
            .replace(/\.(asn|asn1)$/i, "");
          setName(base);
        }
      }
    } catch (err) {
      setError(parseApiError(err, "DIALOG_ERROR"));
    }
  }

  async function handleAddProtocol() {
    const paths = effectivePaths();
    if (!name.trim() || paths.length === 0) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const created = await vasnApi.addCustomProtocol({
        name: name.trim(),
        description: description.trim(),
        defaultRule: ruleChoice === "auto" ? null : ruleChoice,
        defaultRoot: defaultRoot.trim() || null,
        paths,
      });
      await onProtocolsChanged();
      setName("");
      setDescription("");
      setDefaultRoot("");
      setRuleChoice("auto");
      setSelectedPaths([]);
      setManualPathsText("");
      setNotice(
        t("settings.addedNotice", {
          name: created.name,
          count: created.fileCount,
        }),
      );
    } catch (err) {
      setError(parseApiError(err, "ADD_PROTOCOL_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteCustom(protocolId: string) {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await vasnApi.deleteCustomProtocol({ protocolId });
      await onProtocolsChanged();
      setNotice(t("settings.deletedNotice"));
    } catch (err) {
      setError(parseApiError(err, "DELETE_PROTOCOL_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  async function handleResetBuiltins() {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await vasnApi.resetBuiltinProtocols();
      await onProtocolsChanged();
      setNotice(t("settings.resetBuiltinsNotice"));
    } catch (err) {
      setError(parseApiError(err, "RESET_BUILTINS_ERROR"));
    } finally {
      setBusy(false);
    }
  }

  const pathsReady = effectivePaths();

  const breadcrumb: Record<SettingsSectionId, { group: string; title: string; desc: string }> = {
    appearance: {
      group: t("settings.navGroupGeneral"),
      title: t("settings.navAppearance"),
      desc: t("settings.descAppearance"),
    },
    storage: {
      group: t("settings.navGroupGeneral"),
      title: t("settings.navStorage"),
      desc: t("settings.descStorage"),
    },
    builtin: {
      group: t("settings.navGroupProtocols"),
      title: t("settings.navBuiltin"),
      desc: t("settings.descBuiltin"),
    },
    custom: {
      group: t("settings.navGroupProtocols"),
      title: t("settings.navCustom"),
      desc: t("settings.descCustom"),
    },
  };

  const activeMeta = breadcrumb[activeSection];
  const windowStyle = maximized
    ? {
        left: VIEWPORT_MARGIN,
        top: VIEWPORT_MARGIN,
        width: `calc(100vw - ${VIEWPORT_MARGIN * 2}px)`,
        height: `calc(100vh - ${VIEWPORT_MARGIN * 2}px)`,
      }
    : {
        left: rect.x,
        top: rect.y,
        width: rect.w,
        height: rect.h,
      };

  const resizeHandles: ResizeDir[] = ["n", "s", "e", "w", "ne", "nw", "se", "sw"];

  return (
    <div
      className="modal-backdrop settings-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("settings.title")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="settings-window" style={windowStyle}>
        {/* 8-Direction Resizable Edge & Corner Handles */}
        {!maximized &&
          resizeHandles.map((dir) => (
            <div
              key={dir}
              className={`settings-resize-handle dir-${dir}`}
              onPointerDown={startResize(dir)}
              onPointerMove={moveResize}
              onPointerUp={endResize}
              onPointerCancel={endResize}
              aria-hidden="true"
            />
          ))}

        {/* Draggable Desktop Title Bar */}
        <div
          className={`settings-win-header ${maximized ? "is-max" : ""}`}
          onPointerDown={handleHeaderPointerDown}
          onPointerMove={handleHeaderPointerMove}
          onPointerUp={handleHeaderPointerUp}
          onPointerCancel={handleHeaderPointerUp}
          onDoubleClick={handleToggleMaximize}
        >
          <span className="modal-title">⚙ {t("settings.title")}</span>
          <span className="settings-win-drag-hint">{t("settings.dragResizeHint")}</span>
          <div className="settings-win-controls">
            <button
              type="button"
              className="ui-btn xs"
              onClick={handleToggleMaximize}
              title={maximized ? t("settings.restoreWin") : t("settings.maximizeWin")}
              aria-label={maximized ? t("settings.restoreWin") : t("settings.maximizeWin")}
            >
              {maximized ? "❐" : "□"}
            </button>
            <button
              type="button"
              className="ui-btn xs"
              onClick={onClose}
              aria-label={t("common.dismiss")}
            >
              ×
            </button>
          </div>
        </div>

        {/* Classic Left Navigation Tree + Right Configuration Content Split */}
        <div className="settings-split-body">
          <aside className="settings-sidebar" aria-label={t("settings.navAria")}>
            {/* Tree Group 1: General */}
            <div className="settings-tree-group">
              <button
                type="button"
                className="settings-tree-group-btn"
                onClick={() =>
                  setExpandedGroups((g) => ({ ...g, general: !g.general }))
                }
                aria-expanded={expandedGroups.general}
              >
                <span className="settings-tree-arrow">
                  {expandedGroups.general ? "▾" : "▸"}
                </span>
                <span>{t("settings.navGroupGeneral")}</span>
              </button>
              {expandedGroups.general && (
                <div className="settings-tree-children" role="tree">
                  <button
                    type="button"
                    role="treeitem"
                    aria-selected={activeSection === "appearance"}
                    className={`settings-tree-item ${activeSection === "appearance" ? "active" : ""}`}
                    onClick={() => {
                      setActiveSection("appearance");
                      setError(null);
                      setNotice(null);
                    }}
                  >
                    <span className="settings-tree-dot" aria-hidden="true" />
                    <span>{t("settings.navAppearance")}</span>
                  </button>
                  <button
                    type="button"
                    role="treeitem"
                    aria-selected={activeSection === "storage"}
                    className={`settings-tree-item ${activeSection === "storage" ? "active" : ""}`}
                    onClick={() => {
                      setActiveSection("storage");
                      setError(null);
                      setNotice(null);
                    }}
                  >
                    <span className="settings-tree-dot" aria-hidden="true" />
                    <span>{t("settings.navStorage")}</span>
                  </button>
                </div>
              )}
            </div>

            {/* Tree Group 2: Protocol Library */}
            <div className="settings-tree-group">
              <button
                type="button"
                className="settings-tree-group-btn"
                onClick={() =>
                  setExpandedGroups((g) => ({ ...g, protocols: !g.protocols }))
                }
                aria-expanded={expandedGroups.protocols}
              >
                <span className="settings-tree-arrow">
                  {expandedGroups.protocols ? "▾" : "▸"}
                </span>
                <span>{t("settings.navGroupProtocols")}</span>
              </button>
              {expandedGroups.protocols && (
                <div className="settings-tree-children" role="tree">
                  <button
                    type="button"
                    role="treeitem"
                    aria-selected={activeSection === "builtin"}
                    className={`settings-tree-item ${activeSection === "builtin" ? "active" : ""}`}
                    onClick={() => {
                      setActiveSection("builtin");
                      setError(null);
                      setNotice(null);
                    }}
                  >
                    <span className="settings-tree-dot" aria-hidden="true" />
                    <span className="settings-tree-label">{t("settings.navBuiltin")}</span>
                    <span className="settings-tree-count">{builtins.length}</span>
                  </button>
                  <button
                    type="button"
                    role="treeitem"
                    aria-selected={activeSection === "custom"}
                    className={`settings-tree-item ${activeSection === "custom" ? "active" : ""}`}
                    onClick={() => {
                      setActiveSection("custom");
                      setError(null);
                      setNotice(null);
                    }}
                  >
                    <span className="settings-tree-dot" aria-hidden="true" />
                    <span className="settings-tree-label">{t("settings.navCustom")}</span>
                    <span className="settings-tree-count">{customs.length}</span>
                  </button>
                </div>
              )}
            </div>
          </aside>

          {/* Right Configuration Pane */}
          <div className="settings-main">
            <div className="settings-pane-header">
              <div className="settings-breadcrumb">
                <span>{activeMeta.group}</span>
                <span className="settings-crumb-sep">›</span>
                <strong>{activeMeta.title}</strong>
              </div>
              <p className="settings-pane-desc">{activeMeta.desc}</p>
            </div>

            <div className="settings-pane-scroll">
              {error && (
                <div className="inline-error" role="alert">
                  <div className="inline-error-msg">
                    [{error.code}] {error.message}
                  </div>
                  {error.missingModules && error.missingModules.length > 0 && (
                    <div className="missing-modules-row">
                      <span>{t("errors.missingModulesLabel")}:</span>
                      {error.missingModules.map((m) => (
                        <code key={m} className="missing-module-pill">
                          {m}
                        </code>
                      ))}
                    </div>
                  )}
                  {error.detail && (
                    <div className="inline-error-detail">{error.detail}</div>
                  )}
                </div>
              )}

              {notice && (
                <div className="settings-notice" role="status">
                  {notice}
                </div>
              )}

              {/* Page 1: Appearance & Language */}
              {activeSection === "appearance" && (
                <div className="settings-page">
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.themeHeading")}</h3>
                      <span className="settings-hint-inline">
                        {t("settings.persistedInConfig")}
                      </span>
                    </div>
                    <div className="settings-choice-grid">
                      <button
                        type="button"
                        className={`settings-choice-card ${theme === "light" ? "active" : ""}`}
                        onClick={() => onSetTheme("light")}
                      >
                        <div className="settings-theme-preview light" aria-hidden="true">
                          <span className="preview-bar" />
                          <span className="preview-body">
                            <span className="preview-side" />
                            <span className="preview-main" />
                          </span>
                        </div>
                        <div className="settings-choice-meta">
                          <strong>☀ {t("status.light")}</strong>
                          <span>{t("settings.themeLightDesc")}</span>
                        </div>
                        {theme === "light" && (
                          <span className="settings-choice-check">✓</span>
                        )}
                      </button>

                      <button
                        type="button"
                        className={`settings-choice-card ${theme === "dark" ? "active" : ""}`}
                        onClick={() => onSetTheme("dark")}
                      >
                        <div className="settings-theme-preview dark" aria-hidden="true">
                          <span className="preview-bar" />
                          <span className="preview-body">
                            <span className="preview-side" />
                            <span className="preview-main" />
                          </span>
                        </div>
                        <div className="settings-choice-meta">
                          <strong>☾ {t("status.dark")}</strong>
                          <span>{t("settings.themeDarkDesc")}</span>
                        </div>
                        {theme === "dark" && (
                          <span className="settings-choice-check">✓</span>
                        )}
                      </button>
                    </div>
                  </div>

                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.paletteHeading")}</h3>
                    </div>
                    <div className="settings-palette-grid">
                      {PALETTE_OPTIONS.map((opt) => {
                        const isActive = palette === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            className={`settings-palette-card ${isActive ? "active" : ""}`}
                            onClick={() => onSetPalette(opt.id)}
                          >
                            <div className="settings-palette-top">
                              <div className="settings-palette-swatches" aria-hidden="true">
                                {opt.swatches.map((hex) => (
                                  <span
                                    key={hex}
                                    className="settings-palette-swatch"
                                    style={{ background: hex }}
                                  />
                                ))}
                              </div>
                              {isActive && (
                                <span className="settings-choice-check">✓</span>
                              )}
                            </div>
                            <strong className="settings-palette-title">
                              {t(opt.titleKey)}
                            </strong>
                            <span className="settings-palette-desc">
                              {t(opt.descKey)}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.languageHeading")}</h3>
                    </div>
                    <div className="settings-choice-grid">
                      <button
                        type="button"
                        className={`settings-choice-card ${locale === "zh" ? "active" : ""}`}
                        onClick={() => setLocale("zh")}
                      >
                        <div className="settings-choice-meta">
                          <strong>简体中文</strong>
                          <span>Chinese (Simplified) UI & X.691 span labels</span>
                        </div>
                        {locale === "zh" && (
                          <span className="settings-choice-check">✓</span>
                        )}
                      </button>

                      <button
                        type="button"
                        className={`settings-choice-card ${locale === "en" ? "active" : ""}`}
                        onClick={() => setLocale("en")}
                      >
                        <div className="settings-choice-meta">
                          <strong>English</strong>
                          <span>English UI & ITU-T X.691 terminology</span>
                        </div>
                        {locale === "en" && (
                          <span className="settings-choice-check">✓</span>
                        )}
                      </button>
                    </div>
                  </div>
                </div>
              )}

              {/* Page 2: User Directory & Storage Paths */}
              {activeSection === "storage" && (
                <div className="settings-page">
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.pathsHeading")}</h3>
                    </div>
                    <div className="settings-path-list">
                      <div className="settings-path-row">
                        <span className="settings-kv-label">
                          {t("settings.userDirLabel")}
                        </span>
                        <code className="settings-kv-code" title={userDir || "~/.vasn"}>
                          {userDir || "~/.vasn"}
                        </code>
                        <button
                          type="button"
                          className="ui-btn xs"
                          onClick={() =>
                            void handleCopyText("userDir", userDir || "~/.vasn")
                          }
                        >
                          {copiedKey === "userDir"
                            ? t("common.copied")
                            : t("common.copy")}
                        </button>
                      </div>

                      <div className="settings-path-row">
                        <span className="settings-kv-label">
                          {t("settings.protocolsDirLabel")}
                        </span>
                        <code
                          className="settings-kv-code"
                          title={protocolsDir || "~/.vasn/protocols"}
                        >
                          {protocolsDir || "~/.vasn/protocols"}
                        </code>
                        <button
                          type="button"
                          className="ui-btn xs"
                          onClick={() =>
                            void handleCopyText(
                              "protocolsDir",
                              protocolsDir || "~/.vasn/protocols",
                            )
                          }
                        >
                          {copiedKey === "protocolsDir"
                            ? t("common.copied")
                            : t("common.copy")}
                        </button>
                      </div>
                    </div>
                  </div>

                  {/* Configurable Signaling Streams Directory (~/.vasn/streams) */}
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.streamsHeading")}</h3>
                      <span className="settings-hint-inline">
                        {t("settings.streamsDefaultHint")}
                      </span>
                    </div>
                    <div className="settings-streams-edit">
                      <input
                        type="text"
                        className="ui-input mono"
                        value={streamsDraft}
                        placeholder={defaultStreamsDir || "~/.vasn/streams"}
                        onChange={(e) => setStreamsDraft(e.target.value)}
                      />
                      {isTauriRuntime() && (
                        <button
                          type="button"
                          className="ui-btn xs"
                          disabled={busy}
                          onClick={() => {
                            void (async () => {
                              try {
                                const picked = await vasnApi.pickDirectory({
                                  defaultDir: streamsDraft || streamsDir || undefined,
                                });
                                if (picked.paths[0]) {
                                  setStreamsDraft(picked.paths[0]);
                                }
                              } catch (err) {
                                setError(parseApiError(err, "DIALOG_ERROR"));
                              }
                            })();
                          }}
                        >
                          {t("settings.browseBtn")}
                        </button>
                      )}
                      <button
                        type="button"
                        className="ui-btn xs primary"
                        disabled={busy || !streamsDraft.trim()}
                        onClick={() => {
                          void (async () => {
                            setBusy(true);
                            setError(null);
                            try {
                              const cleaned = streamsDraft.trim();
                              const isDefault =
                                defaultStreamsDir && cleaned === defaultStreamsDir;
                              await onUpdateStreamsDir(isDefault ? null : cleaned);
                              setNotice(t("settings.streamsSavedNotice"));
                            } catch (err) {
                              setError(parseApiError(err, "CONFIG_ERROR"));
                            } finally {
                              setBusy(false);
                            }
                          })();
                        }}
                      >
                        {t("settings.saveDirBtn")}
                      </button>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={busy}
                        onClick={() => {
                          void (async () => {
                            setBusy(true);
                            setError(null);
                            try {
                              setStreamsDraft(defaultStreamsDir || "~/.vasn/streams");
                              await onUpdateStreamsDir(null);
                              setNotice(t("settings.streamsResetNotice"));
                            } catch (err) {
                              setError(parseApiError(err, "CONFIG_ERROR"));
                            } finally {
                              setBusy(false);
                            }
                          })();
                        }}
                      >
                        {t("common.reset")}
                      </button>
                    </div>
                    <div className="settings-storage-note">
                      {t("settings.storageLayoutNote")}
                    </div>
                  </div>

                  {/* Configurable Build Profiles Directory (~/.vasn/profiles) */}
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>{t("settings.profilesHeading")}</h3>
                      <span className="settings-hint-inline">
                        {t("settings.profilesDefaultHint")}
                      </span>
                    </div>
                    <div className="settings-streams-edit">
                      <input
                        type="text"
                        className="ui-input mono"
                        value={profilesDraft}
                        placeholder={defaultProfilesDir || "~/.vasn/profiles"}
                        onChange={(e) => setProfilesDraft(e.target.value)}
                      />
                      {isTauriRuntime() && (
                        <button
                          type="button"
                          className="ui-btn xs"
                          disabled={busy}
                          onClick={() => {
                            void (async () => {
                              try {
                                const picked = await vasnApi.pickDirectory({
                                  defaultDir:
                                    profilesDraft || profilesDir || undefined,
                                });
                                if (picked.paths[0]) {
                                  setProfilesDraft(picked.paths[0]);
                                }
                              } catch (err) {
                                setError(parseApiError(err, "DIALOG_ERROR"));
                              }
                            })();
                          }}
                        >
                          {t("settings.browseBtn")}
                        </button>
                      )}
                      <button
                        type="button"
                        className="ui-btn xs primary"
                        disabled={busy || !profilesDraft.trim()}
                        onClick={() => {
                          void (async () => {
                            setBusy(true);
                            setError(null);
                            try {
                              const cleaned = profilesDraft.trim();
                              const isDefault =
                                defaultProfilesDir &&
                                cleaned === defaultProfilesDir;
                              await onUpdateProfilesDir(
                                isDefault ? null : cleaned,
                              );
                              setNotice(t("settings.profilesSavedNotice"));
                            } catch (err) {
                              setError(parseApiError(err, "CONFIG_ERROR"));
                            } finally {
                              setBusy(false);
                            }
                          })();
                        }}
                      >
                        {t("settings.saveDirBtn")}
                      </button>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={busy}
                        onClick={() => {
                          void (async () => {
                            setBusy(true);
                            setError(null);
                            try {
                              setProfilesDraft(
                                defaultProfilesDir || "~/.vasn/profiles",
                              );
                              await onUpdateProfilesDir(null);
                              setNotice(t("settings.profilesResetNotice"));
                            } catch (err) {
                              setError(parseApiError(err, "CONFIG_ERROR"));
                            } finally {
                              setBusy(false);
                            }
                          })();
                        }}
                      >
                        {t("common.reset")}
                      </button>
                    </div>
                  </div>
                </div>
              )}

              {/* Page 3: Built-in 3GPP Rel-17 Protocols */}
              {activeSection === "builtin" && (
                <div className="settings-page">
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>
                        {t("protocols.builtinSection")} ({builtins.length})
                      </h3>
                      <button
                        type="button"
                        className="ui-btn xs"
                        disabled={busy}
                        onClick={() => void handleResetBuiltins()}
                      >
                        {t("settings.resetBuiltinsBtn")}
                      </button>
                    </div>
                    <div className="settings-proto-list">
                      {builtins.map((p) => (
                        <div key={p.id} className="settings-proto-row stacked">
                          <div className="settings-proto-info">
                            <strong>{p.name}</strong>
                            <span className="proto-source-badge builtin">
                              {p.spec}
                            </span>
                            <span className="welcome-rule-badge">
                              {p.defaultRule.toUpperCase()}
                            </span>
                            <span className="settings-proto-meta mono">
                              {p.defaultRoot} ·{" "}
                              {t("protocols.fileCount", { count: p.fileCount })}
                            </span>
                          </div>
                          <div className="settings-proto-files mono">
                            {p.files.join(", ")}
                          </div>
                        </div>
                      ))}
                    </div>
                  </div>
                </div>
              )}

              {/* Page 4: Custom Saved Protocols + Add New */}
              {activeSection === "custom" && (
                <div className="settings-page">
                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>+ {t("settings.addCustomTitle")}</h3>
                      <span className="settings-hint-inline">
                        {t("settings.copyModeHint")}
                      </span>
                    </div>

                    <div className="settings-form-grid">
                      <label className="settings-field">
                        <span>{t("settings.protoNameLabel")}</span>
                        <input
                          type="text"
                          className="ui-input"
                          placeholder={t("settings.protoNamePlaceholder")}
                          value={name}
                          onChange={(e) => setName(e.target.value)}
                        />
                      </label>

                      <label className="settings-field">
                        <span>{t("bar.rule")}</span>
                        <select
                          className="ui-select"
                          value={ruleChoice}
                          onChange={(e) =>
                            setRuleChoice(e.target.value as "auto" | EncodingRule)
                          }
                        >
                          <option value="auto">{t("settings.ruleAuto")}</option>
                          <option value="aper">APER (Aligned)</option>
                          <option value="uper">UPER (Unaligned)</option>
                        </select>
                      </label>

                      <label className="settings-field">
                        <span>{t("settings.defaultRootLabel")}</span>
                        <input
                          type="text"
                          className="ui-input mono"
                          placeholder={t("settings.defaultRootPlaceholder")}
                          value={defaultRoot}
                          onChange={(e) => setDefaultRoot(e.target.value)}
                        />
                      </label>

                      <label className="settings-field">
                        <span>{t("settings.descriptionLabel")}</span>
                        <input
                          type="text"
                          className="ui-input"
                          placeholder={t("settings.descriptionPlaceholder")}
                          value={description}
                          onChange={(e) => setDescription(e.target.value)}
                        />
                      </label>
                    </div>

                    <div className="settings-files-box">
                      {isTauriRuntime() ? (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            flexWrap: "wrap",
                          }}
                        >
                          <button
                            type="button"
                            className="ui-btn"
                            onClick={() => void handlePickAsnFiles()}
                            disabled={busy}
                          >
                            {t("settings.pickAsnFilesBtn")}
                          </button>
                          {selectedPaths.length > 0 && (
                            <button
                              type="button"
                              className="ui-btn xs"
                              onClick={() => setSelectedPaths([])}
                            >
                              {t("welcome.clearRecent")}
                            </button>
                          )}
                          <span className="settings-hint-inline">
                            {t("protocols.fileCount", {
                              count: selectedPaths.length,
                            })}
                          </span>
                        </div>
                      ) : (
                        <textarea
                          className="popover-textarea"
                          rows={3}
                          placeholder={t("settings.manualPathsPlaceholder")}
                          value={manualPathsText}
                          onChange={(e) => setManualPathsText(e.target.value)}
                        />
                      )}

                      {selectedPaths.length > 0 && (
                        <div className="settings-selected-files">
                          {selectedPaths.map((p) => (
                            <span
                              key={p}
                              className="settings-file-chip mono"
                              title={p}
                            >
                              {p.replace(/\\/g, "/").split("/").pop()}
                              <button
                                type="button"
                                className="chip-x"
                                onClick={() =>
                                  setSelectedPaths((prev) =>
                                    prev.filter((x) => x !== p),
                                  )
                                }
                              >
                                ×
                              </button>
                            </span>
                          ))}
                        </div>
                      )}
                    </div>

                    <div
                      style={{
                        display: "flex",
                        justifyContent: "flex-end",
                        marginTop: 6,
                      }}
                    >
                      <button
                        type="button"
                        className="ui-btn primary"
                        disabled={
                          busy || !name.trim() || pathsReady.length === 0
                        }
                        onClick={() => void handleAddProtocol()}
                      >
                        {busy
                          ? t("compiler.compiling")
                          : t("settings.saveCustomBtn")}
                      </button>
                    </div>
                  </div>

                  <div className="settings-section">
                    <div className="settings-section-head">
                      <h3>
                        {t("protocols.customSection")} ({customs.length})
                      </h3>
                    </div>
                    {customs.length === 0 ? (
                      <div className="welcome-empty-note">
                        {t("settings.noCustomYet")}
                      </div>
                    ) : (
                      <div className="settings-proto-list">
                        {customs.map((p) => (
                          <div key={p.id} className="settings-proto-row">
                            <div className="settings-proto-info">
                              <strong>{p.name}</strong>
                              <span className="welcome-rule-badge">
                                {p.defaultRule.toUpperCase()}
                              </span>
                              <span className="settings-proto-meta mono">
                                {p.defaultRoot} ·{" "}
                                {t("protocols.fileCount", {
                                  count: p.fileCount,
                                })}
                              </span>
                            </div>
                            <button
                              type="button"
                              className="ui-btn xs danger"
                              disabled={busy}
                              onClick={() => void handleDeleteCustom(p.id)}
                            >
                              {t("settings.deleteBtn")}
                            </button>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>

        {/* Bottom Dialog Footer + Subtle Corner Resize Grip */}
        <div className="settings-win-footer">
          <span className="settings-footer-path mono" title={userDir || "~/.vasn"}>
            {userDir ? `${userDir}/config.json` : "~/.vasn/config.json"}
          </span>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <button type="button" className="ui-btn primary" onClick={onClose}>
              {t("common.dismiss")}
            </button>
          </div>
          {!maximized && <span className="settings-corner-grip" aria-hidden="true" />}
        </div>
      </div>
    </div>
  );
}
