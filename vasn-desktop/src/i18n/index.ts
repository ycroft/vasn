import {
  createContext,
  createElement,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
} from "react";
import type { SpanRoleName } from "../api/types";

export type Locale = "en" | "zh";
export type TranslationParams = Record<string, string | number>;

export const LOCALE_STORAGE_KEY = "vasn-locale";

const EN_TRANSLATIONS = {
  // App & Common
  "app.documentTitle": "VASN Studio — Vectorized ASN.1 Protocol Analyzer & Compiler",
  "workspace.defaultName": "Workspace",
  "common.dismiss": "Dismiss",
  "common.dismissError": "Dismiss error",
  "common.cancel": "Cancel",
  "common.add": "Add",
  "common.copy": "Copy",
  "common.copied": "Copied ✓",
  "common.reset": "Reset",
  "common.loading": "Loading",

  // WorkspaceBar
  "bar.brandTitle": "VASN Studio ({runtime} transport)",
  "bar.preset": "Preset",
  "bar.presetAria": "Workspace preset",
  "bar.customWorkspace": "Custom: {name}",
  "bar.loadPath": "Load Path",
  "bar.loadPathTitle": "Load local .asn files or directory",
  "bar.loadPopoverTitle": "Load Local ASN.1 Paths",
  "bar.loadPopoverHintPrefix": "Enter one or more absolute file (",
  "bar.loadPopoverHintSuffix": ") or directory paths (one per line).",
  "bar.compileAndLoad": "Compile & Load",
  "bar.rule": "Rule",
  "bar.ruleAria": "Encoding rule",
  "bar.root": "Root",
  "bar.selectRootTitle": "Select root PDU type",
  "bar.noRootTypes": "(no root types)",
  "bar.filterRootTypes": "Filter {count} root types…",
  "bar.noMatchingTypes": "No matching types",
  "bar.showingFirstRoots": "Showing first {shown} of {total} — refine search",
  "bar.modeAria": "Workspace mode",
  "bar.modeTrace": "Trace Inspector",
  "bar.modeCompiler": "Compiler Studio",
  "bar.switchLanguage": "Switch language (EN / 中文)",
  "bar.switchLanguageAria": "Toggle display language between English and Chinese",
  "bar.switchToLight": "Switch to light theme",
  "bar.switchToDark": "Switch to dark theme",
  "bar.toggleThemeAria": "Toggle color theme",

  // TraceWorkspace
  "trace.pduHex": "PDU Hex",
  "trace.hexPlaceholder": "Paste hex bytes (e.g. 00 11 00 20 00 00 ...)",
  "trace.decode": "Decode",
  "trace.decoding": "Decoding…",
  "trace.formatHex": "Format Hex",
  "trace.formatHexTitle": "Group hex into uppercase byte pairs",
  "trace.sizeSummary": "{bytes} bytes · {bits} bits",
  "trace.fullCoverage": "✓ 100% Bit Coverage",
  "trace.fullCoverageTitle":
    "Every bit in the PDU is accounted for by a typed provenance span",
  "trace.partialCoverage": "Partial Coverage",
  "trace.partialCoverageTitle": "Some bits are not covered by a span",
  "trace.diffSingle": "Δ {count} byte changed",
  "trace.diffPlural": "Δ {count} bytes changed",
  "trace.diffTitle": "Bytes modified compared to the previous bitstream",

  // ProtocolTree
  "tree.aria": "Protocol Tree",
  "tree.title": "Tree",
  "tree.filterPlaceholder": "Filter fields…",
  "tree.expand": "Expand",
  "tree.expandTitle": "Expand all nodes",
  "tree.collapse": "Collapse",
  "tree.collapseTitle": "Collapse to root",
  "tree.emptyTitle": "No Decoded PDU",
  "tree.emptyHint":
    "Enter hex above and click Decode to inspect the protocol tree.",
  "tree.noMatchTitle": "No Matching Fields",
  "tree.noMatchHint": "Clear the search filter to show all {count} nodes.",
  "tree.ownsBitsTitle": "Owns {role} bits",

  // Semantic Role Groups (Legend & Tooltips)
  "roleGroup.value": "Value",
  "roleGroup.preamble": "Preamble",
  "roleGroup.extension": "Extension",
  "roleGroup.choice": "CHOICE",
  "roleGroup.length": "Length",
  "roleGroup.padding": "Padding",

  "roleGroupDesc.value": "Decoded ASN.1 payload value bits",
  "roleGroupDesc.preamble": "OPTIONAL / DEFAULT presence bitmap bits",
  "roleGroupDesc.extension": "Extension root marker & extension addition bitmap",
  "roleGroupDesc.choice": "CHOICE alternative index selector bits",
  "roleGroupDesc.length":
    "Length determinant, OpenType length, or fragment length",
  "roleGroupDesc.padding":
    "APER byte-alignment padding or trailing PDU zero padding",

  // HexBitGrid
  "grid.aria": "Hex and Binary Bit-Grid",
  "grid.bytesPerRowAria": "Bytes per row",
  "grid.displayModeAria": "Grid display mode",
  "grid.modeBoth": "Hex + Bits",
  "grid.modeHex": "Hex",
  "grid.modeBits": "Bits",
  "grid.roleLegendAria": "Bit role legend",
  "grid.rolePillTitle": "{label}: {description} ({count} spans)",
  "grid.pinnedBit": "Pinned bit #{bit}",
  "grid.pinnedNode": "Pinned node #{node}",
  "grid.clearPin": "Clear (Esc)",
  "grid.emptyTitle": "Empty Bitstream",
  "grid.emptyHint":
    "Decode a hex PDU to view synchronized hex bytes and bit cells.",
  "grid.byteTooltip": "Byte {index} (0x{hex})",

  // BitInspectorBar
  "inspector.emptyHint":
    "Hover or click any bit cell to inspect exact ASN.1 provenance.",
  "inspector.zeroBits": "0 bits",
  "inspector.idleHint":
    "Hover any bit, hex byte, or tree node to inspect X.691 provenance · Click to pin · Esc to clear",
  "inspector.idleSummary": "{bytes} B · {bits} bits · {spans} spans",
  "inspector.bitPos": "Bit #{bit} (Byte {byte} · b{bitInByte})",
  "inspector.spanRangeSingle": "Span [{start}..{end}) ({len} bit)",
  "inspector.spanRangePlural": "Span [{start}..{end}) ({len} bits)",
  "inspector.uncoveredBit": "Uncovered Bit",
  "inspector.breadcrumbTitle": "ASN.1 node hierarchy",
  "inspector.noOwningNode": "No owning node",

  // PayloadPanel
  "payload.aria": "Payload Inspector and Editor",
  "payload.statusEmpty": "No payload",
  "payload.statusReadOnly": "Read-only provenance JSON",
  "payload.statusDirty": "Modified (unsynced)",
  "payload.statusSynced": "Synced with bitstream",
  "payload.encoding": "Encoding…",
  "payload.reEncode": "Re-Encode → Hex",
  "payload.reEncodeTitle":
    "Re-encode edited payload into hex and diff changed bytes (Ctrl/Cmd+Enter)",
  "payload.emptyTitle": "No Decoded Payload",
  "payload.emptyHint":
    "Decoded VASN-JSON v1, XER XML, and ASN.1 Value views appear here.",
  "payload.editorAria": "{format} payload editor",

  // CompilerStudio
  "compiler.leftAria": "ASN.1 Sources and Compiler Config",
  "compiler.rightAria": "IR and Rust Codegen Output",
  "compiler.asnModules": "ASN.1 Modules",
  "compiler.addModule": "+ Add Module",
  "compiler.recompile": "Recompile Schema",
  "compiler.compiling": "Compiling…",
  "compiler.customWorkspaceName": "Custom Workspace",
  "compiler.compiledBanner":
    "Compiled {modules} modules · {types} types · {iocSets} IOC sets",
  "compiler.removeModuleTitle": "Remove module",
  "compiler.sourceEditorAria": "ASN.1 source editor for {filename}",
  "compiler.noSources": "No ASN.1 source modules loaded.",
  "compiler.storagePolicy": "Storage Policy",
  "compiler.storagePool": "pool (BumpArena default)",
  "compiler.storageStaticCap32": "static-cap=32 (FixedVec)",
  "compiler.storageCustom": "Custom policy…",
  "compiler.policyString": "Policy String",
  "compiler.tierAuto": "Auto Hybrid (2-Tier SIMD-First)",
  "compiler.tierTableOpt": "Table (Shared T/M)",
  "compiler.tierUnrolledOpt": "Unrolled (HOT + SIMD)",
  "compiler.hotPathProfile": "Hot-Path Profile (.vasn-profile)",
  "compiler.pathCaps": "Per-Path --cap Overrides (Type.field=N)",
  "compiler.pathCapsPlaceholder":
    "# One override per line\nProtocolIE-Container.items=16",
  "compiler.targetSummary": "Target: {rule} · Root: {root}",
  "compiler.generatingRust": "Generating Rust…",
  "compiler.generateRust": "Generate Rust",
  "compiler.generateRustPlain": "Generate Rust",
  "compiler.generateRustForRule": "Generate Rust ({rule})",
  "compiler.tabIr": "IR & SIMD Inspector",
  "compiler.tabRust": "Generated Rust (.rs)",
  "compiler.kpiTypes": "Total IR Types",
  "compiler.kpiMods": "{count} mods",
  "compiler.kpiRoots": "{count} roots",
  "compiler.kpiFields": "{count} fields",
  "compiler.kpiIocSets": "IOC Dispatch Sets",
  "compiler.irSearchPlaceholder":
    "Search TypeId, Name, Kind, Regime, Active Ops…",
  "compiler.simdOnly": "SIMD only",
  "compiler.queryIr": "Query IR",
  "compiler.loadingIr": "Loading IR tables…",
  "compiler.emptyIr": "Compile or load a workspace to inspect IR.",
  "compiler.colId": "ID",
  "compiler.colName": "Name",
  "compiler.colKind": "Kind",
  "compiler.colRegime": "Regime",
  "compiler.colBits": "Bits",
  "compiler.colStorage": "Storage",
  "compiler.noIrMatch": "No IR types match filter.",
  "compiler.iocTablesTitle": "IOC Dispatch Tables ({count})",
  "compiler.iocEntries": "{count} entries · {status}",
  "compiler.iocExtensible": "extensible",
  "compiler.iocSealed": "sealed",
  "compiler.iocKeys": "Keys: {keys}",
  "compiler.rustEmptyTitle": "No Generated Rust Yet",
  "compiler.rustEmptyHintPrefix": "Configure storage policy / ",
  "compiler.rustEmptyHintMid": " on the left and click ",
  "compiler.rustEmptyHintSuffix": ".",
  "compiler.tablePill": "Table: {count}",
  "compiler.unrolledPill": "Unrolled: {count}",
  "compiler.simdPill": "SIMD: {count}",
  "compiler.hotPill": "HOT: {count}",
  "compiler.badgeTable": "Table",
  "compiler.badgeUnrolled": "Unrolled",
  "compiler.rustStats":
    "{kb} KB · {lines} lines · {structs} structs · {choices} choices",
  "compiler.copyCode": "Copy Code",
  "compiler.exportRs": "Export .rs",
  "compiler.outputPath": "Output Path",
  "compiler.writeFile": "Write File",
  "compiler.exportSaved": "Saved {bytes} bytes to {path}",
  "compiler.errPathCapsFormat":
    "Line {line}: expected 'Type.field=N' format (got '{text}')",
  "compiler.errPathCapsMissingKey":
    "Line {line}: missing type/field path before '='",
  "compiler.errPathCapsNotInt":
    "Line {line} ('{key}'): capacity must be an integer in 1..=65535 (got '{val}')",
  "compiler.errPathCapsBounds":
    "Line {line} ('{key}'): capacity {val} is out of u16 bounds (must be 1..=65535)",

  // MenuBar
  "menu.aria": "Application menu bar",
  "menu.file": "File",
  "menu.filePresets": "Built-in & 3GPP Presets",
  "menu.fileOpenLocal": "Open Local ASN.1 Paths…",
  "menu.edit": "Edit",
  "menu.editFormatHex": "Format Hex Bytes",
  "menu.editCopyHex": "Copy PDU Hex",
  "menu.editCopyPayload": "Copy Serialized Payload",
  "menu.editClearSelection": "Clear Selection",
  "menu.view": "View",
  "menu.viewTreePane": "Protocol Tree Pane",
  "menu.viewPayloadPane": "Payload Inspector Pane",
  "menu.viewInspectorDock": "Bit Provenance Dock",
  "menu.viewExpandAll": "Expand All Tree Nodes",
  "menu.viewCollapseAll": "Collapse Tree to Root",
  "menu.viewResetLayout": "Reset Panel Layout",
  "menu.tools": "Tools",
  "menu.toolsDecode": "Decode PDU",
  "menu.toolsRuleAper": "Encoding Rule: APER (Aligned)",
  "menu.toolsRuleUper": "Encoding Rule: UPER (Unaligned)",
  "menu.toolsRecompile": "Recompile ASN.1 Schema",
  "menu.toolsGenerateRust": "Generate Hybrid Rust Code",
  "menu.help": "Help",
  "menu.helpShortcuts": "Keyboard Shortcuts…",
  "menu.helpAbout": "About VASN Studio…",

  // Toolbar & Panes
  "toolbar.aria": "Main workbench toolbar",
  "toolbar.panelTogglesAria": "Toggle workspace panels",
  "grid.title": "Bitstream",
  "grid.pinnedField": "Selected: {field}",
  "inspector.dockTitle": "X.691 Bit Provenance Inspector",
  "inspector.modeLocked": "Selected",
  "inspector.modePreview": "Hover Preview",
  "inspector.modeIdle": "Idle",
  "inspector.collapseDock": "Hide Bit Inspector Dock",

  // StatusBar
  "status.schemaStats": "{types} types · {ioc} IOC",
  "status.selected": "SELECTED",
  "status.preview": "PREVIEW",
  "status.ready": "Ready · Click any field or bit to lock selection",
  "status.toggleDockTitle": "Toggle X.691 Bit Provenance Dock (Ctrl+J)",
  "status.inspectorLabel": "Inspector",
  "status.light": "Light",
  "status.dark": "Dark",

  // Dialogs
  "dialog.shortcutsTitle": "Keyboard Shortcuts",
  "dialog.aboutTitle": "About VASN Studio",
  "dialog.shortcutSwitchMode": "Switch Trace Inspector / Compiler Studio",
  "dialog.shortcutTreeNav": "Navigate, expand, or collapse protocol tree",
  "dialog.shortcutReEncode": "Re-encode edited payload into hex",
  "dialog.aboutDesc":
    "Vectorized ASN.1 (ITU-T X.680–X.683 / X.691) bit-level protocol analyzer, bidirectional tracer, and 2-tier SIMD-first hybrid Rust compiler workbench.",

  // Scheme A Perspective Menus & Empty Cold-Start Welcome Screen
  "bar.openFiles": "Open .asn File(s)…",
  "bar.openFolder": "Open Folder…",
  "bar.noWorkspace": "No Workspace Open",
  "bar.recommendedRootsGroup": "Recommended Top-Level Roots",
  "bar.allExportedTypesGroup": "All Exported Types",
  "menu.fileOpenFiles": "Open ASN.1 File(s)…",
  "menu.fileOpenFolder": "Open ASN.1 Folder…",
  "menu.fileOpenManual": "Open Local Path Manually…",
  "menu.fileRecent": "Recent Opened",
  "menu.fileExamples": "Examples",
  "menu.fileCloseWorkspace": "Close Workspace",
  "menu.trace": "Trace",
  "menu.build": "Build",
  "menu.buildAddModule": "New ASN.1 Module…",
  "menu.viewBuildConfig": "Build Configuration Drawer",
  "compiler.configDrawerTitle": "Build Configuration & Profile",
  "welcome.subtitle":
    "Select a built-in 3GPP protocol or open local ASN.1 file(s) to trace APER/UPER bitstreams or generate hybrid SIMD Rust codecs.",
  "welcome.openFiles": "Open .asn File(s)…",
  "welcome.openFolder": "Open ASN.1 Folder…",
  "welcome.multiSelectLabel": "Multi-Module Tip:",
  "welcome.multiSelectTip":
    "If a protocol spans multiple ASN.1 module files (via IMPORTS), select all related .asn files together (Ctrl/Cmd+Click).",
  "welcome.lastDirLabel": "Last opened location:",
  "welcome.defaultDirLabel": "Default open directory:",
  "welcome.recentTitle": "Recent Opened",
  "welcome.clearRecent": "Clear",
  "welcome.noRecent":
    "No recent items yet. Built-in protocols and local .asn file sets you open will appear here.",
  "welcome.examplesTitle": "Examples",
  "welcome.noExamples": "No examples detected.",
  "welcome.hexSamplesLabel": "Signaling .hex Samples:",
  "welcome.hexSamplesNote":
    "Real Wireshark-verified 3GPP signaling payloads (.hex) are pre-stored in ~/.vasn/streams — open any Trace tab and click Open .hex File… to decode.",
  "welcome.streamsNote":
    "Pre-stored 3GPP .hex signaling streams live in ~/.vasn/streams — open or save your own streams directly inside any Trace tab.",

  // Built-in & Custom Protocol Library (~/.vasn/protocols/)
  "protocols.libraryTitle": "Built-in & Saved Protocols",
  "protocols.pickerBtn": "Protocols",
  "protocols.pickerTitle": "Load a built-in 3GPP or custom saved protocol from ~/.vasn/protocols",
  "protocols.builtinSection": "Built-in 3GPP Rel-17 Protocols",
  "protocols.customSection": "Custom Saved Protocols",
  "protocols.badgeCustom": "Custom",
  "protocols.addCustomShort": "Manage / Add",
  "protocols.manageInSettings": "Manage Protocols / Settings…",
  "protocols.noneFound": "No protocols found in ~/.vasn/protocols.",
  "protocols.fileCount": "{count} file(s)",

  // Trace .hex file & Forward Encode
  "trace.openHexFile": "Open .hex File…",
  "trace.openHexFileTitle": "Load a .hex, .txt, or .bin/.per signaling payload file and decode",
  "trace.saveHexFile": "Save Stream…",
  "trace.saveHexFileTitle": "Save current hex stream as .hex (defaults to ~/.vasn/streams) (Ctrl+S)",
  "trace.savedStreamNotice": "Saved {name}",
  "payload.statusReadyEncode": "Ready to encode → Hex",
  "payload.encodeForward": "Encode → Hex",
  "payload.forwardPlaceholder":
    "Paste hex bytes above (or click Open .hex File…) to decode,\nOR enter VASN-JSON / XML / ASN.1 value here and click Encode → Hex.",

  // Settings Modal (~/.vasn/)
  "settings.openBtn": "Settings",
  "settings.openTitle": "Manage ~/.vasn user directory, built-in 3GPP protocols, and custom protocols",
  "settings.menuEntry": "Settings & Protocol Library…",
  "settings.title": "Settings & Protocol Library",
  "settings.generalSection": "User Data Directory & Preferences",
  "settings.userDirLabel": "User Directory:",
  "settings.protocolsDirLabel": "Protocol Store:",
  "settings.streamsDirLabel": "Signaling Streams:",
  "settings.streamsHeading": "Signaling Streams Directory",
  "settings.streamsDefaultHint": "Default: ~/.vasn/streams",
  "settings.browseBtn": "Browse…",
  "settings.saveDirBtn": "Save",
  "settings.streamsSavedNotice": "Signaling streams directory updated in ~/.vasn/config.json.",
  "settings.streamsResetNotice": "Restored default signaling streams directory (~/.vasn/streams).",
  "settings.appearanceLabel": "Appearance & Language:",
  "settings.addCustomTitle": "Add Custom Protocol to Library",
  "settings.copyModeHint": "Files are validated and copied into ~/.vasn/protocols/custom/",
  "settings.protoNameLabel": "Protocol Name",
  "settings.protoNamePlaceholder": "e.g. Custom-F1AP or MyTelemetry",
  "settings.ruleAuto": "Auto-detect (APER / UPER)",
  "settings.defaultRootLabel": "Default Root Type (optional)",
  "settings.defaultRootPlaceholder": "Leave blank for automatic graph ranking",
  "settings.descriptionLabel": "Description (optional)",
  "settings.descriptionPlaceholder": "Short note for this protocol",
  "settings.pickAsnFilesBtn": "Select .asn File(s) (Multi-select)…",
  "settings.manualPathsPlaceholder":
    "Enter one or more absolute .asn / .asn1 file paths (one per line)…",
  "settings.saveCustomBtn": "Validate & Save Protocol",
  "settings.noCustomYet":
    "No custom protocols saved yet. Add frequently used .asn schemas above so they are always one click away.",
  "settings.deleteBtn": "Delete",
  "settings.resetBuiltinsBtn": "Reset Built-ins",
  "settings.addedNotice": "Saved custom protocol '{name}' ({count} files) into ~/.vasn/protocols/custom/.",
  "settings.deletedNotice": "Custom protocol removed from ~/.vasn/protocols/custom/.",
  "settings.resetBuiltinsNotice": "Built-in 3GPP Rel-17 protocols restored (custom protocols untouched).",
  "settings.navAria": "Settings categories",
  "settings.navGroupGeneral": "General",
  "settings.navGroupProtocols": "Protocol Library",
  "settings.navAppearance": "Appearance & Language",
  "settings.navStorage": "Directories & Storage",
  "settings.navBuiltin": "Built-in 3GPP",
  "settings.navCustom": "Custom Protocols",
  "settings.descAppearance": "Customize VASN Studio color theme and display language. Saved automatically to ~/.vasn/config.json.",
  "settings.descStorage": "Inspect where VASN Studio stores user preferences, seeded 3GPP specs, custom protocols, and pre-stored signaling .hex streams.",
  "settings.descBuiltin": "Bundled 3GPP Rel-17 (V17.5.0) ASN.1 protocol definitions automatically synced to ~/.vasn/protocols/builtin/.",
  "settings.descCustom": "Import and manage your own frequently used ASN.1 schemas under ~/.vasn/protocols/custom/.",
  "settings.themeHeading": "Color Mode",
  "settings.persistedInConfig": "Synced with ~/.vasn/config.json",
  "settings.themeLightDesc": "Clean low-saturation daylight (default)",
  "settings.themeDarkDesc": "Matte low-glare dark workspace",
  "settings.paletteHeading": "Color Palette",
  "settings.paletteNordicTitle": "Nordic Slate",
  "settings.paletteNordicDesc": "Muted slate-blue & sage aligned with VASN icon",
  "settings.paletteWarmTitle": "Warm Graphite",
  "settings.paletteWarmDesc": "Warm paper light & pure neutral graphite dark",
  "settings.paletteSwissTitle": "Monochrome Swiss",
  "settings.paletteSwissDesc": "Ultra-minimal borderless neutral gray craft",
  "settings.languageHeading": "Interface Language",
  "settings.pathsHeading": "Local Data & Resource Paths",
  "settings.storageLayoutNote": "Built-in 3GPP specs live under protocols/builtin/, user-added schemas under protocols/custom/, and pre-stored or user-saved .hex signaling streams under streams/ (configurable above and never overwritten by upgrades).",
  "settings.dragResizeHint": "Drag title bar · Resize edges",
  "settings.maximizeWin": "Maximize window",
  "settings.restoreWin": "Restore window size",

  // Missing-Module Recovery Diagnostics
  "errors.missingModulesLabel": "Missing imported module(s)",
  "errors.addMissingFilesBtn": "Add Missing .asn File(s)…",

  // Multi-Tab Document Workbench
  "tabs.aria": "Open workspace tabs",
  "tabs.blankTitle": "New Tab",
  "tabs.blankStatus": "Blank Tab",
  "tabs.untitledTrace": "Trace Tab",
  "tabs.untitledCompiler": "Compiler Tab",
  "tabs.badgeTrace": "TRC",
  "tabs.badgeCompiler": "BLD",
  "tabs.closeTab": "Close Tab",
  "tabs.newTabTooltip": "Open a new Trace, Compiler, or Blank tab",
  "tabs.openCount": "{count} tab(s)",
  "tabs.openAsLabel": "Open Into",
  "tabs.traceTabShort": "Trace Tab",
  "tabs.compilerTabShort": "Compiler Tab",
  "tabs.traceTabTitle": "Trace Tab",
  "tabs.traceTabDesc":
    "Open a protocol with a blank bitstream — paste hex or open a .hex file to inspect X.691 bits, or encode JSON/XML/ASN.1.",
  "tabs.compilerTabTitle": "Compiler Tab",
  "tabs.compilerTabDesc":
    "Edit ASN.1 modules, inspect IR/IOC/SIMD hints, and generate 2-tier SIMD-first hybrid Rust codecs.",
  "tabs.emptyTabBtn": "Empty Tab",
  "tabs.openTraceAction": "Trace",
  "tabs.openCompilerAction": "Compile",
  "tabs.traceToolbarAria": "Trace tab toolbar",
  "tabs.compilerToolbarAria": "Compiler tab toolbar",
  "tabs.openInCompiler": "Create Compile Project",
  "tabs.openInCompilerTitle": "Create a new compiler project tab from this schema",
  "tabs.openInTrace": "Open Trace",
  "tabs.openInTraceTitle":
    "Open this compiled schema in a new Trace tab to decode or encode bitstreams",
  "tabs.emptyTraceTitle": "No ASN.1 Schema Loaded",
  "tabs.emptyTraceHint":
    "Choose a built-in protocol or open one or more local .asn files above to start tracing.",
  "tabs.emptyCompilerTitle": "No ASN.1 Schema Loaded",
  "tabs.emptyCompilerHint":
    "Choose a built-in protocol or open one or more local .asn files above to inspect IR and generate Rust.",
  "menu.newTabSection": "New Tab",
  "menu.newTraceTab": "New Trace Tab",
  "menu.newCompilerTab": "New Compiler Tab",
  "menu.newBlankTab": "New Blank Tab",
  "menu.openIntoTabSection": "Open Local ASN.1 File(s)",
  "menu.openFilesTrace": "Open .asn File(s) → Trace Tab…",
  "menu.openFolderTrace": "Open Folder → Trace Tab…",
  "menu.openFilesCompiler": "Open .asn File(s) → Compiler Tab…",
  "menu.openFolderCompiler": "Open Folder → Compiler Tab…",
  "menu.closeCurrentTab": "Close Current Tab",
  "menu.closeAllTabs": "Close All Tabs",

  // Diagnostics & Strict / Tolerant Mode
  "diag.modeLabel": "Mode",
  "diag.modeAria": "Decode error handling mode",
  "diag.modeStrict": "Strict",
  "diag.modeTolerant": "Tolerant",
  "diag.modeStrictTooltip":
    "Strict X.691 Mode (default):\n• Stop immediately at the first decode error while keeping the decoded partial tree & unconsumed bits\n• Non-zero APER alignment / trailing padding bits are reported as Error\n• Extra trailing bytes after a complete PDU are reported as Error",
  "diag.modeTolerantTooltip":
    "Tolerant Fault-Isolation Mode (all tolerated anomalies are recorded as Warning):\n1. Bounded Containers (OpenType / Extension Additions / CONTAINING): isolate inner error, keep partial subtree, skip to outer byte boundary, and continue decoding remaining IEs\n2. Non-zero Alignment / Trailing Padding (X.691 §11.1.4 / §11.1.3): downgrade to Warning and continue\n3. Extra Trailing Bytes after Complete PDU: keep full tree and record trailing bytes as Warning",
  "diag.tabLabel": "Diagnostics",
  "diag.statusFailed": "Decode Failed",
  "diag.statusPartial": "Partial Decode",
  "diag.statusWarnings": "Tolerant Warnings",
  "diag.errorCount": "{count} error(s)",
  "diag.warnCount": "{count} warning(s)",
  "diag.consumedProgress": "Decoded {consumed}/{total} bits ({pct}%)",
  "diag.jumpToFault": "Jump to Fault",
  "diag.prevDiag": "Previous diagnostic",
  "diag.nextDiag": "Next diagnostic",
  "diag.retryTolerant": "Retry in Tolerant Mode",
  "diag.severityError": "ERROR",
  "diag.severityWarning": "WARNING",
  "diag.expected": "Expected",
  "diag.actual": "Actual",
  "diag.suggestion": "Suggestion",
  "diag.bitContext": "Bit Context Microscope",
  "diag.callStack": "ASN.1 Call Stack",
  "diag.containerBounds": "Container [{start}..{end})",
  "diag.bitPosShort": "Bit #{bit} · Byte {byte}:b{bitInByte}",
  "diag.emptyTitle": "No Decode Diagnostics",
  "diag.emptyHint":
    "The bitstream decoded cleanly under ITU-T X.691 with zero errors or warnings.",
  "diag.emptyNoTraceHint":
    "Decode a hex PDU to inspect bit-level diagnostics, call stacks, and X.691 fault analysis.",
  "diag.treeFailedRootTitle": "Decode Stopped at Root Type",
  "diag.treeFailedRootHint":
    "Inspect the Diagnostics panel on the right and the highlighted fault byte in the Bitstream Grid.",
  "diag.legendError": "Fault",
  "diag.legendWarn": "Warning",
  "diag.legendUnconsumed": "Unconsumed",
  "diag.byteFaultTooltip": "Byte {index} (0x{hex}) · {severity}: {message}",
  "diag.byteUnconsumedTooltip": "Byte {index} (0x{hex}) · Unconsumed trailing byte",
  "diag.unconsumedBit": "Unconsumed Bit",
  "diag.unconsumedAfterStop": "After stop point Bit #{consumed} (+{delta} bit)",
  "diag.copyReport": "Copy Report",
  "diag.statusBarFailed": "✕ Failed ({errors} err)",
  "diag.statusBarPartial": "✕ Partial {consumed}/{total}b",
  "diag.statusBarWarnings": "⚠ {warnings} warning(s)",
  "payload.statusPartial": "Partial decode (edit before re-encoding)",

  // Wave 2 — Compiler Workbench Redesign (Build Profiles, Type Explorer, Optimization Summary, VirtualRustViewer)
  "compiler.profilePanelTitle": "Build Profile",
  "compiler.profileBuiltinDefault": "Default · Arena Pool / SIMD On / No Hot",
  "compiler.profileBuiltinDesc":
    "Built-in default strategy: BumpArena pool, automatic SIMD unrolling, no hot-path pinning.",
  "compiler.profileSelectAria": "Select build profile preset",
  "compiler.profileSave": "Save",
  "compiler.profileSaveAs": "Save As",
  "compiler.profileDelete": "Delete",
  "compiler.profileSaveAsNamePlaceholder": "Profile name (e.g. UPER-LowLatency)",
  "compiler.profileSaveAsDescPlaceholder": "Short description (optional)",
  "compiler.profileConfirmSave": "Save Profile",
  "compiler.profileSavedNotice": "Saved profile '{name}'",
  "compiler.profileDeletedNotice": "Deleted profile '{name}'",
  "compiler.profileTabStructure": "Structure & Memory",
  "compiler.profileTabMemory": "Memory",
  "compiler.profileTabOpt": "Optimization",
  "compiler.profileTabCost": "Cost Model",
  "compiler.profileTabJson": "JSON",
  "compiler.rootsListLabel": "Entry Roots",
  "compiler.rootsListTipTitle": "Compile Entry Roots (1..N)",
  "compiler.rootsListTipLine1":
    "Specifies one or more top-level ASN.1 types to compile into a single Rust crate. All shared sub-types are deduplicated automatically.",
  "compiler.rootsListTipLine2":
    "At least one root is required before generating Rust code. Built-in Default leaves roots empty so you choose the exact PDUs for your protocol.",
  "compiler.rootsClear": "Clear",
  "compiler.rootsEmptyHint":
    "No entry roots configured yet. Click + Add above or + Root in the right type list.",
  "compiler.rootUnknownBadge": "Unknown",
  "compiler.rootRemoveTitle": "Remove root '{name}'",
  "compiler.rootPickerTitle": "Select Compile Entry Roots",
  "compiler.rootPickerSearchPlaceholder": "Search type or module name…",
  "compiler.rootPickerEmpty": "No matching ASN.1 types found.",
  "compiler.rootPickerCandidateTag": "Entry",
  "compiler.rootPickerMoreHint":
    "{count} more types hidden — type a keyword to narrow results.",
  "compiler.rootPickerSelectedCount": "{count} selected",
  "compiler.rootPickerConfirm": "Apply",
  "compiler.codegenOptionsLabel": "Code Generation Options",
  "compiler.apiExportAllLabel": "Export public API for all reachable types",
  "compiler.apiExportAllTipTitle": "Public Rust Codec API Scope (--api)",
  "compiler.apiExportAllTipLine1":
    "Unchecked (default: roots): Only configured entry root types expose pub fn decode_pdu / encode_pdu, minimizing public surface and binary .text size.",
  "compiler.apiExportAllTipLine2":
    "Checked (all): Every reachable nominal struct/enum exposes pub fn decode_pdu / encode_pdu.",
  "compiler.flattenIeLabel": "3GPP ProtocolIE Flattening",
  "compiler.flattenIeTipTitle": "3GPP APER ProtocolIE Structural Flattening",
  "compiler.flattenIeTipLine1":
    "Automatically flattens 3GPP S1AP / X2AP / NGAP / XnAP ProtocolIE-Container, ProtocolExtensionContainer, choice-Extensions, and InitiatingMessage/Outcome envelopes into direct Rust fields.",
  "compiler.flattenIeTipLine2":
    "Applies to APER only; automatically skipped when generating UPER without modifying your saved profile.",
  "compiler.flattenUperNote":
    "APER only — automatically skipped under current UPER rule.",
  "compiler.flattenStatsNote":
    "Flattened: {containers} containers · {exts} ext containers · {choices} choice-ext · {envelopes} envelopes · {suppressed} wrappers eliminated",
  "compiler.errNoRootsConfigured":
    "Please add at least one entry root type in Build Profile before generating Rust code.",
  "compiler.explorerNoRootsBanner":
    "No entry roots configured — browsing all schema types. Select 1 or more roots to run reachability & optimization planning.",
  "compiler.explorerUnknownRootsBanner":
    "{count} configured root(s) not found in this workspace ({names}).",
  "compiler.explorerUnknownHotTypesBanner":
    "{count} hot type(s) not found or unreachable from current roots ({names}) — Rust code generation will fail.",
  "compiler.rootsAddBtn": "Add Roots",
  "compiler.filterFlattened": "Flattened",
  "compiler.actionAddRoot": "+ Root",
  "compiler.actionRemoveRoot": "✓ Root",
  "compiler.actionAddRootTitle": "Add '{name}' as a compile entry root",
  "compiler.actionRemoveRootTitle": "Remove '{name}' from compile entry roots",
  "compiler.badgeSuppressed": "Suppressed",
  "compiler.optRowRoots": "Entry Roots",
  "compiler.optRowApiExport": "Public API Entries",
  "compiler.optRowApiExportRootsDesc": "Roots only (--api=roots)",
  "compiler.optRowApiExportAllDesc": "All reachable nominal types (--api=all)",
  "compiler.optRowFlattenIe": "3GPP ProtocolIE Flattening",
  "compiler.optRowFlattenIeDesc":
    "{containers} L2 containers · {exts} L3 ext · {emptyExts} empty ext · {choices} choice-ext · {envelopes} envelopes ({suppressed} eliminated)",
  "compiler.memoryPolicyLabel": "Container Memory Policy",
  "compiler.memoryModePool": "Full Memory Pool",
  "compiler.memoryModeStaticHybrid": "Static Hybrid",
  "compiler.memoryPoolCardTitle":
    "Zero-heap BumpArena pool slices (&'a [T]) for all lists",
  "compiler.memoryPoolCardDesc":
    "All SEQUENCE OF / SET OF containers borrow dynamically from BumpArena with no fixed-capacity cap limits or truncation.",
  "compiler.memoryAutoThresholdLabel": "Auto-Staticize Threshold",
  "compiler.memoryAutoThresholdSub": "SIZE UB ≤ N",
  "compiler.memoryAutoThresholdHint": "0 = manual only",
  "compiler.memoryAutoThresholdTipTitle":
    "Auto-Staticize Threshold (SIZE UB ≤ N)",
  "compiler.memoryAutoThresholdTipLine1":
    "Non-extensible lists with an ASN.1 SIZE upper bound in 1..=N automatically staticize to FixedVec<T, UB> using their actual spec UB (never truncating larger lists).",
  "compiler.memoryAutoThresholdTipLine2":
    "Larger, unbounded, or extensible (...) lists automatically fall back to BumpArena pool slices. Set to 0 to disable automatic staticization and apply manual rules only.",
  "compiler.memoryPolicyTipTitle": "Container Memory Policy",
  "compiler.memoryPolicyTipLine1":
    "Full Memory Pool: Every SEQUENCE OF / SET OF list uses zero-heap BumpArena slices (&'a [T]) with no fixed-capacity cap limits.",
  "compiler.memoryPolicyTipLine2":
    "Static Hybrid: Staticizes qualifying small bounded lists (SIZE UB ≤ N) and explicitly pinned paths into inline FixedVec<T, N>, falling back to BumpArena pool for all other lists.",
  "compiler.pathCapsLabel": "Fixed List Capacity Rules (Priority)",
  "compiler.pathCapsTipTitle": "Fixed List Capacity Rules (Highest Priority)",
  "compiler.pathCapsTipLine1":
    "Overrides the Auto-Staticize Threshold above with highest priority. One rule per line using nearest NamedType / NamedType.member path (e.g. S1SetupRequest.protocolIEs = 16).",
  "compiler.pathCapsTipLine2":
    "Unconfigured paths follow the Auto-Staticize Threshold above, or fall back to BumpArena pool slices.",
  "compiler.pathCapsTipLine3":
    "SIMD note: Staticizing eligible fixed-width lists into inline FixedVec unlocks UPER BatchInt / BatchStruct SIMD bulk paths.",
  "compiler.optSimdAutoLabel": "SIMD Auto-Unroll",
  "compiler.optSimdAutoTipTitle": "SIMD Auto-Unroll",
  "compiler.optSimdAutoTipLine1":
    "Automatically recognizes high-gain SIMD patterns (FixedBitWindow, Cross-Layer Window, BatchStruct, SparsePreamble, BatchInt) and unrolls qualifying types.",
  "compiler.optSimdAutoTipLine2":
    "Non-qualifying cold types stay on shared Table-driven descriptors to keep generated code compact.",
  "compiler.optHotEnableLabel": "Enable Hot-Path Unroll",
  "compiler.optHotTipTitle": "Hot-Path Specialization",
  "compiler.optHotTipLine1":
    "Unrolls listed ASN.1 types and their mandatory/hot child paths up to Unroll Depth (1..=16) for straight-line codec execution.",
  "compiler.optHotTipLine2":
    "Rare OPTIONAL and extension (...) branches remain cold/Table unless explicitly listed.",
  "compiler.optHotTypesLabel": "Hot Types",
  "compiler.optHotTypesPlaceholder":
    "Comma or newline separated, e.g. S1AP-PDU, InitiatingMessage",
  "compiler.optHotDepthLabel": "Depth",
  "compiler.optHotUnknownWarn":
    "{count} hot type(s) not found or unreachable from current roots ({names}). Code generation will fail until fixed.",
  "compiler.optCostTitle": "Advanced Cost Model",
  "compiler.optCostCustomizedBadge": "{count} customized",
  "compiler.optCostResetBtn": "Reset Defaults",
  "compiler.optCostColParam": "Parameter",
  "compiler.optCostColDefault": "Default",
  "compiler.optCostColRange": "Range",
  "compiler.optCostColValue": "Value",
  "compiler.optCostSummaryDefault": "{total} thresholds · all defaults",
  "compiler.optCostSummaryCustom": "{customized} / {total} customized",
  "compiler.optCostResetRowTitle": "Reset '{name}' to default",
  "compiler.optCostRatioNumAria": "Coverage numerator",
  "compiler.optCostRatioDenAria": "Coverage denominator",
  "compiler.optCostGroupColdGate": "Cold Auto-Unroll Gate",
  "compiler.optCostGroupBitSparse": "Bit-Window & Sparse Scan",
  "compiler.optCostGroupHotInlineSroa": "Hot Propagation, Inlining & SROA",
  "compiler.optCostMaxColdRootFields": "Max Cold Root Fields",
  "compiler.optCostMaxColdRootFieldsTip":
    "Maximum root member count for cold automatic unrolling (FixedBitWindow / SparsePreamble) unless coverage ratio passes (0..=1024, default 24).",
  "compiler.optCostMinSavedReads": "Min Saved Bit-Reads",
  "compiler.optCostMinSavedReadsTip":
    "Minimum saved bit-reads (fused_leaf_fields - run_count) for cold FixedBitWindow auto-unrolling (1..=64, default 2).",
  "compiler.optCostMinCoverageRatio": "Min Coverage Ratio",
  "compiler.optCostMinCoverageRatioTip":
    "Top-level root-field coverage fraction num/den (0 <= num <= den, 1 <= den <= 1000, default 1/3); meeting it bypasses the cold root-count ceiling.",
  "compiler.optCostMinSparseRun": "Min Sparse Preamble Run",
  "compiler.optCostMinSparseRunTip":
    "Minimum contiguous root OPTIONAL/DEFAULT run length required to activate SparsePreamble jump scanning (2..=256, default 8).",
  "compiler.optCostMaxCrossLayerDepth": "Max Cross-Layer Depth",
  "compiler.optCostMaxCrossLayerDepthTip":
    "Maximum nesting depth for cross-layer FixedBitWindow / TableBitWindow flattening (1..=8, default 4).",
  "compiler.optCostMaxHotIocEntries": "Max Hot IOC Entries",
  "compiler.optCostMaxHotIocEntriesTip":
    "Maximum OpenType IOC set size through which --hot BFS propagates automatically (0..=1024, default 16).",
  "compiler.optCostMaxInlineSeq": "Max Inline SEQ Fields",
  "compiler.optCostMaxInlineSeqTip":
    "Maximum root field count for HOT non-recursive zero-extension SEQUENCE/SET #[inline(always)] promotion (0..=256, default 8).",
  "compiler.optCostMaxInlineChoice": "Max Inline CHOICE Arms",
  "compiler.optCostMaxInlineChoiceTip":
    "Maximum root alternative count for HOT non-recursive zero-extension CHOICE #[inline(always)] promotion (0..=256, default 4).",
  "compiler.optCostMaxSroaDepth": "Max SROA Depth",
  "compiler.optCostMaxSroaDepthTip":
    "Maximum recursion depth when checking UPER pure-register SROA bitwriter eligibility (0..=16, default 8).",
  "compiler.optCostMaxSroaWrapperDepth": "Max SROA Wrapper Depth",
  "compiler.optCostMaxSroaWrapperDepthTip":
    "Maximum single-field wrapper SEQUENCE nesting depth for UPER SROA encode_pdu delegation (0..=16, default 4).",
  "compiler.optCostGroupAutoLoopChoice": "Auto-Unroll: Loop Body & CHOICE (P4/P5)",
  "compiler.optCostGroupAutoRootEnvelope": "Auto-Unroll: PDU Root Envelope (P6)",
  "compiler.optCostGroupAutoInline": "Auto-Unroll Inlining Caps",
  "compiler.optCostMaxAutoSeqOfElemFields": "Max Loop-Body Fields",
  "compiler.optCostMaxAutoSeqOfElemFieldsTip":
    "Maximum root fields for automatic P4 SEQUENCE OF / FlatSingleIeList loop-body struct unrolling (0 disables P4; 0..=64, default 12).",
  "compiler.optCostMaxAutoSeqOfChildDepth": "Max Loop Child Depth",
  "compiler.optCostMaxAutoSeqOfChildDepthTip":
    "Maximum inline child SEQUENCE/SET propagation depth inside a P4 loop-body struct (0 promotes direct list element only; 0..=4, default 2).",
  "compiler.optCostMaxAutoChoiceArms": "Max Auto CHOICE Arms",
  "compiler.optCostMaxAutoChoiceArmsTip":
    "Maximum root/extension arm count for P5/P6 automatic CHOICE unrolling (0 disables CHOICE and root-envelope auto-unrolling; 0..=64, default 16).",
  "compiler.optCostMaxAutoChoiceArmZeroExtFields": "Max Zero-Ext CHOICE Arm Fields",
  "compiler.optCostMaxAutoChoiceArmZeroExtFieldsTip":
    "Maximum root fields for a zero-extension inline CHOICE root-arm SEQUENCE promoted via P5 (capped by Max Root Struct Fields; 0..=64, default 6).",
  "compiler.optCostMaxAutoFlatContainerChoiceArms": "Max Flat-Container CHOICE Arms",
  "compiler.optCostMaxAutoFlatContainerChoiceArmsTip":
    "Maximum root arms for small CHOICE types referenced inside an APER FlatIeContainer (capped by Max Auto CHOICE Arms; 0..=64, default 8).",
  "compiler.optCostMaxAutoRootEnvelopeDepth": "Max Root Envelope Depth",
  "compiler.optCostMaxAutoRootEnvelopeDepthTip":
    "Maximum envelope BFS depth from exported PDU roots (CHOICE or 1–2 field wrapper SEQUENCE) for P6 auto-unrolling (0 disables P6; 0..=12, default 6).",
  "compiler.optCostMaxAutoRootStructFields": "Max Root Struct Fields",
  "compiler.optCostMaxAutoRootStructFieldsTip":
    "Maximum root fields for compact SEQUENCE/SET structs promoted along a P6 root envelope or as P5 CHOICE root arms (0..=64, default 12).",
  "compiler.optCostMaxAutoRootBodyHops": "Max Root Body Hops",
  "compiler.optCostMaxAutoRootBodyHopsTip":
    "Maximum body-struct hop depth once P6 root-envelope BFS leaves the CHOICE/wrapper envelope layer (0..=8, default 2).",
  "compiler.optCostMaxAutoRootBodyTotalFields": "Max Root Body Total Fields",
  "compiler.optCostMaxAutoRootBodyTotalFieldsTip":
    "Minimum floor for total fields (root + outlined #[cold] extensions) allowed on a P6 root-envelope body struct (0..=256, default 32).",
  "compiler.optCostMaxAutoInlineSeqFields": "Max Auto-Inline SEQ Fields",
  "compiler.optCostMaxAutoInlineSeqFieldsTip":
    "Maximum root fields for an AUTO (non-HOT) SEQUENCE/SET before forcing #[inline(never)] to prevent call-site code bloat (0..=64, default 12).",
  "compiler.optCostMaxAutoInlineNonUnitFields": "Max Auto-Inline Non-Unit Fields",
  "compiler.optCostMaxAutoInlineNonUnitFieldsTip":
    "Maximum non-unit-enum root fields for a non-SIMD AUTO SEQUENCE/SET before forcing #[inline(never)] (0..=64, default 4).",
  "compiler.optCostMaxAutoInlineChoiceArms": "Max Auto-Inline CHOICE Arms",
  "compiler.optCostMaxAutoInlineChoiceArmsTip":
    "Maximum root arms for an AUTO (non-HOT) CHOICE before forcing #[inline(never)] (0..=64, default 2).",
  "compiler.optStatusPureTable":
    "No unrolling enabled — all types use shared Table-driven descriptors (minimal code size).",
  "compiler.optStatusSimdOnly":
    "Auto-unrolling high-gain SIMD operators; remaining types stay Table-driven.",
  "compiler.optStatusHotOnly":
    "Unrolling {count} hot type(s) (depth {depth}); SIMD auto-unroll is off.",
  "compiler.optStatusHotNoTypes":
    "Hot-path unroll is enabled, but no hot types are listed yet (falling back to Table).",
  "compiler.optStatusBoth":
    "Auto-unrolling SIMD operators + {count} hot type(s) (depth {depth}); remaining types stay Table-driven.",
  "compiler.optStatusSimdHotEmpty":
    "Auto-unrolling high-gain SIMD operators (hot-path enabled with 0 hot types).",
  "compiler.jsonErrorPrefix": "JSON validation error: {error}",
  "compiler.jsonFormatBtn": "Format JSON",
  "compiler.asnJumpIndicator": "Located {file}:{line}",

  "compiler.tabExplorer": "Type & Optimization Explorer",
  "compiler.explorerSearchPlaceholder":
    "Search type name, module, operator, reason…",
  "compiler.explorerReachableOnly": "Reachable from roots only",
  "compiler.filterAll": "All",
  "compiler.filterUnrolled": "Unrolled",
  "compiler.filterSimd": "SIMD Hit",
  "compiler.filterHot": "Hot Path",
  "compiler.filterBlocked": "Threshold Blocked",
  "compiler.filterSeqOf": "Lists (SEQ OF)",
  "compiler.filterIoc": "IOC Tables",
  "compiler.colTypeName": "Type",
  "compiler.colKindBits": "Kind / Width",
  "compiler.colStrategy": "Strategy",
  "compiler.colOpsStatus": "Active Ops / Status",
  "compiler.colActions": "Actions",
  "compiler.colIocDispatch": "Dispatch",
  "compiler.colIocCount": "Entries",
  "compiler.colIocStatus": "Status",
  "compiler.colIocSampleKeys": "Sample Keys",
  "compiler.actionPinHot": "Add to Hot Path",
  "compiler.actionUnpinHot": "Remove from Hot Path",
  "compiler.actionSetCap": "+ Set Cap",
  "compiler.actionCapAdded": "✓ Cap Set",
  "compiler.actionCapSetTitle":
    "Add '{path} = 16' to per-path list capacity overrides",
  "compiler.jumpToAsnTitle": "Jump to ASN.1 definition at {file}:{line}",
  "compiler.unreachableTag": "unreachable",
  "compiler.blockedTag": "Blocked",
  "compiler.detailTitle": "Type Detail Inspector",
  "compiler.detailDecision": "Decision",
  "compiler.detailBlocked": "Blocked",
  "compiler.detailMembers": "Members ({count})",
  "compiler.detailNoMembers": "Primitive or alias type without composite members.",
  "compiler.colMemberName": "Member",
  "compiler.colMemberType": "Type",
  "compiler.colMemberAttrs": "Attrs",
  "compiler.colMemberBits": "Bits",
  "compiler.colMemberOp": "Operator",
  "compiler.noIocMatch": "No IOC dispatch tables match filter.",

  "compiler.optSummaryTitle": "Optimization Summary",
  "compiler.optSummaryCompact":
    "{total} types (Unrolled {unrolled} / Table {table}) · {simd} SIMD hits",
  "compiler.optSummaryColItem": "Optimization",
  "compiler.optSummaryColCount": "Count",
  "compiler.optSummaryColDesc": "Notes",
  "compiler.optRowTable": "Shared Table-Driven (Table)",
  "compiler.optRowTableDesc": "Compact shared runtime descriptors",
  "compiler.optRowUnrolled": "Specialized Unrolled",
  "compiler.optRowUnrolledDesc":
    "HOT only {hotOnly} / SIMD only {simdOnly} / HOT+SIMD {both}",
  "compiler.optRowFixedWin": "FixedBitWindow",
  "compiler.optRowFixedWinDesc":
    "Fused fixed-width bitfield packing (incl. {cross} cross-layer)",
  "compiler.optRowBatchStruct": "BatchStruct",
  "compiler.optRowBatchStructDesc":
    "UPER fixed-stride struct list bulk SIMD",
  "compiler.optRowSparsePreamble": "SparsePreamble",
  "compiler.optRowSparsePreambleDesc":
    "tzcnt bitmap scan skipping >=8 optional fields",
  "compiler.optRowBatchInt": "BatchInt",
  "compiler.optRowBatchIntDesc": "Vectorized constrained integer array",
  "compiler.optRowBlocked": "SIMD Not Applied",
  "compiler.optRowBlockedDesc": "Skipped by cold gain gate or SIMD switch",
  "compiler.editSource": "Edit Source",
  "compiler.doneEditing": "Done Editing",
  "compiler.asnSearchPlaceholder": "Search ASN.1 source (Enter / Shift+Enter)…",
  "compiler.asnSearchAria": "Search ASN.1 source code",
  "compiler.sourceViewerAria": "ASN.1 source viewer for {filename}",
  "compiler.rustSearchPlaceholder":
    "Search generated Rust (Enter / Shift+Enter)…",
  "compiler.rustSearchAria": "Search generated Rust code",
  "compiler.rustSearchPrev": "Previous match (Shift+Enter)",
  "compiler.rustSearchNext": "Next match (Enter)",
  "compiler.rustSearchClear": "Clear search",

  "settings.profilesHeading": "Build Profiles Directory",
  "settings.profilesDefaultHint": "Default: ~/.vasn/profiles",
  "settings.profilesSavedNotice":
    "Build profiles directory updated in ~/.vasn/config.json.",
  "settings.profilesResetNotice":
    "Restored default build profiles directory (~/.vasn/profiles).",
} as const;

export type TranslationKey = keyof typeof EN_TRANSLATIONS;

const ZH_TRANSLATIONS: Record<TranslationKey, string> = {
  // App & Common
  "app.documentTitle": "VASN Studio — 向量化 ASN.1 协议分析与编译工作台",
  "workspace.defaultName": "工作区",
  "common.dismiss": "关闭",
  "common.dismissError": "关闭错误提示",
  "common.cancel": "取消",
  "common.add": "添加",
  "common.copy": "复制",
  "common.copied": "已复制 ✓",
  "common.reset": "重置",
  "common.loading": "加载中",

  // WorkspaceBar
  "bar.brandTitle": "VASN Studio（{runtime} 传输）",
  "bar.preset": "预设",
  "bar.presetAria": "工作区预设",
  "bar.customWorkspace": "自定义：{name}",
  "bar.loadPath": "加载路径",
  "bar.loadPathTitle": "加载本地 .asn 文件或目录",
  "bar.loadPopoverTitle": "加载本地 ASN.1 路径",
  "bar.loadPopoverHintPrefix": "输入一个或多个绝对文件（",
  "bar.loadPopoverHintSuffix": "）或目录路径（每行一条）。",
  "bar.compileAndLoad": "编译并加载",
  "bar.rule": "规则",
  "bar.ruleAria": "编码规则",
  "bar.root": "根类型",
  "bar.selectRootTitle": "选择根 PDU 类型",
  "bar.noRootTypes": "（无根类型）",
  "bar.filterRootTypes": "筛选 {count} 个根类型…",
  "bar.noMatchingTypes": "无匹配类型",
  "bar.showingFirstRoots": "仅显示前 {shown}/{total} 项 — 请细化搜索",
  "bar.modeAria": "工作区模式",
  "bar.modeTrace": "跟踪检视",
  "bar.modeCompiler": "编译工作台",
  "bar.switchLanguage": "切换语言（EN / 中文）",
  "bar.switchLanguageAria": "在中英文界面之间切换",
  "bar.switchToLight": "切换到浅色主题",
  "bar.switchToDark": "切换到深色主题",
  "bar.toggleThemeAria": "切换颜色主题",

  // TraceWorkspace
  "trace.pduHex": "PDU 十六进制",
  "trace.hexPlaceholder": "粘贴十六进制字节（如 00 11 00 20 00 00 ...）",
  "trace.decode": "解码",
  "trace.decoding": "解码中…",
  "trace.formatHex": "格式化",
  "trace.formatHexTitle": "将十六进制整理为大写字节对",
  "trace.sizeSummary": "{bytes} 字节 · {bits} 比特",
  "trace.fullCoverage": "✓ 100% 比特覆盖",
  "trace.fullCoverageTitle": "PDU 中每个比特均已归属到带类型的溯源跨度",
  "trace.partialCoverage": "部分覆盖",
  "trace.partialCoverageTitle": "部分比特未被跨度覆盖",
  "trace.diffSingle": "Δ {count} 字节变化",
  "trace.diffPlural": "Δ {count} 字节变化",
  "trace.diffTitle": "相对上一次比特流发生变化的字节数",

  // ProtocolTree
  "tree.aria": "协议树",
  "tree.title": "协议树",
  "tree.filterPlaceholder": "筛选字段…",
  "tree.expand": "展开",
  "tree.expandTitle": "展开全部节点",
  "tree.collapse": "折叠",
  "tree.collapseTitle": "折叠至根节点",
  "tree.emptyTitle": "尚无解码 PDU",
  "tree.emptyHint": "在上方输入十六进制并点击解码，即可查看协议结构树。",
  "tree.noMatchTitle": "无匹配字段",
  "tree.noMatchHint": "清空筛选条件以显示全部 {count} 个节点。",
  "tree.ownsBitsTitle": "包含{role}比特",

  // Semantic Role Groups (Legend & Tooltips)
  "roleGroup.value": "值",
  "roleGroup.preamble": "前导",
  "roleGroup.extension": "扩展",
  "roleGroup.choice": "CHOICE",
  "roleGroup.length": "长度",
  "roleGroup.padding": "填充",

  "roleGroupDesc.value": "已解码的 ASN.1 载荷值比特",
  "roleGroupDesc.preamble": "OPTIONAL / DEFAULT 存在性前导位图",
  "roleGroupDesc.extension": "扩展根标记与扩展附加项位图",
  "roleGroupDesc.choice": "CHOICE 分支索引选择比特",
  "roleGroupDesc.length": "长度指示符、OpenType 长度或分片长度",
  "roleGroupDesc.padding": "APER 字节对齐填充或 PDU 尾部零填充",

  // HexBitGrid
  "grid.aria": "十六进制与二进制比特网格",
  "grid.bytesPerRowAria": "每行字节数",
  "grid.displayModeAria": "网格显示模式",
  "grid.modeBoth": "十六进制+比特",
  "grid.modeHex": "十六进制",
  "grid.modeBits": "比特",
  "grid.roleLegendAria": "比特角色图例",
  "grid.rolePillTitle": "{label}：{description}（{count} 个跨度）",
  "grid.pinnedBit": "已固定 比特 #{bit}",
  "grid.pinnedNode": "已固定 节点 #{node}",
  "grid.clearPin": "清除 (Esc)",
  "grid.emptyTitle": "空比特流",
  "grid.emptyHint": "解码十六进制 PDU 后，将在此同步展示字节与比特网格。",
  "grid.byteTooltip": "字节 {index} (0x{hex})",

  // BitInspectorBar
  "inspector.emptyHint": "悬停或点击任意比特单元，查看精确的 ASN.1 溯源信息。",
  "inspector.zeroBits": "0 比特",
  "inspector.idleHint":
    "悬停任意比特、字节或树节点查看 X.691 溯源 · 点击固定 · Esc 清除",
  "inspector.idleSummary": "{bytes} B · {bits} 比特 · {spans} 跨度",
  "inspector.bitPos": "比特 #{bit}（字节 {byte} · b{bitInByte}）",
  "inspector.spanRangeSingle": "跨度 [{start}..{end})（{len} 比特）",
  "inspector.spanRangePlural": "跨度 [{start}..{end})（{len} 比特）",
  "inspector.uncoveredBit": "未覆盖比特",
  "inspector.breadcrumbTitle": "ASN.1 节点层级",
  "inspector.noOwningNode": "无归属节点",

  // PayloadPanel
  "payload.aria": "载荷检视与编辑器",
  "payload.statusEmpty": "无载荷",
  "payload.statusReadOnly": "只读溯源 JSON",
  "payload.statusDirty": "已修改（未同步）",
  "payload.statusSynced": "已与比特流同步",
  "payload.encoding": "编码中…",
  "payload.reEncode": "重编码 → Hex",
  "payload.reEncodeTitle":
    "将编辑后的载荷重新编码为十六进制并高亮差异字节（Ctrl/Cmd+Enter）",
  "payload.emptyTitle": "尚无解码载荷",
  "payload.emptyHint":
    "解码后的 VASN-JSON v1、XER XML 与 ASN.1 Value 视图将显示于此。",
  "payload.editorAria": "{format} 载荷编辑器",

  // CompilerStudio
  "compiler.leftAria": "ASN.1 源码与编译配置",
  "compiler.rightAria": "IR 与 Rust 代码生成输出",
  "compiler.asnModules": "ASN.1 模块",
  "compiler.addModule": "+ 添加模块",
  "compiler.recompile": "重新编译 Schema",
  "compiler.compiling": "编译中…",
  "compiler.customWorkspaceName": "自定义工作区",
  "compiler.compiledBanner":
    "已编译 {modules} 个模块 · {types} 个类型 · {iocSets} 个 IOC 集合",
  "compiler.removeModuleTitle": "移除模块",
  "compiler.sourceEditorAria": "{filename} 的 ASN.1 源码编辑器",
  "compiler.noSources": "未加载 ASN.1 源码模块。",
  "compiler.storagePolicy": "存储策略",
  "compiler.storagePool": "pool（默认 BumpArena 内存池）",
  "compiler.storageStaticCap32": "static-cap=32（固定容量 FixedVec）",
  "compiler.storageCustom": "自定义策略…",
  "compiler.policyString": "策略字符串",
  "compiler.tierAuto": "自动混合（两层 SIMD 优先）",
  "compiler.tierTableOpt": "查表（共享 T/M 表驱动）",
  "compiler.tierUnrolledOpt": "展开（HOT + SIMD）",
  "compiler.hotPathProfile": "热路径配置（.vasn-profile）",
  "compiler.pathCaps": "按路径 --cap 覆盖（Type.field=N）",
  "compiler.pathCapsPlaceholder":
    "# 每行一条覆盖规则\nProtocolIE-Container.items=16",
  "compiler.targetSummary": "目标：{rule} · 根类型：{root}",
  "compiler.generatingRust": "正在生成 Rust…",
  "compiler.generateRust": "生成 Rust",
  "compiler.generateRustPlain": "生成 Rust",
  "compiler.generateRustForRule": "生成 Rust（{rule}）",
  "compiler.tabIr": "IR 与 SIMD 检视",
  "compiler.tabRust": "生成的 Rust 代码 (.rs)",
  "compiler.kpiTypes": "IR 类型总数",
  "compiler.kpiMods": "{count} 模块",
  "compiler.kpiRoots": "{count} 根类型",
  "compiler.kpiFields": "{count} 字段",
  "compiler.kpiIocSets": "IOC 派发集合",
  "compiler.irSearchPlaceholder":
    "搜索 TypeId、名称、类别、约束模式、生效算子…",
  "compiler.simdOnly": "仅显示 SIMD",
  "compiler.queryIr": "查询 IR",
  "compiler.loadingIr": "正在加载 IR 表…",
  "compiler.emptyIr": "请先编译或加载工作区以检视 IR。",
  "compiler.colId": "ID",
  "compiler.colName": "名称",
  "compiler.colKind": "类别",
  "compiler.colRegime": "约束模式",
  "compiler.colBits": "位宽",
  "compiler.colStorage": "存储",
  "compiler.noIrMatch": "没有匹配筛选条件的 IR 类型。",
  "compiler.iocTablesTitle": "IOC 派发表（{count}）",
  "compiler.iocEntries": "{count} 项 · {status}",
  "compiler.iocExtensible": "可扩展",
  "compiler.iocSealed": "封闭",
  "compiler.iocKeys": "键值：{keys}",
  "compiler.rustEmptyTitle": "尚未生成 Rust 代码",
  "compiler.rustEmptyHintPrefix": "在左侧配置存储策略或 ",
  "compiler.rustEmptyHintMid": "，然后点击",
  "compiler.rustEmptyHintSuffix": "。",
  "compiler.tablePill": "查表：{count}",
  "compiler.unrolledPill": "展开：{count}",
  "compiler.simdPill": "SIMD 触发：{count}",
  "compiler.hotPill": "HOT 路径：{count}",
  "compiler.badgeTable": "查表",
  "compiler.badgeUnrolled": "展开",
  "compiler.rustStats":
    "{kb} KB · {lines} 行 · {structs} 结构体 · {choices} 选择",
  "compiler.copyCode": "复制代码",
  "compiler.exportRs": "导出 .rs",
  "compiler.outputPath": "输出路径",
  "compiler.writeFile": "写入文件",
  "compiler.exportSaved": "已保存 {bytes} 字节至 {path}",
  "compiler.errPathCapsFormat":
    "第 {line} 行：期望 'Type.field=N' 格式（实际为 '{text}'）",
  "compiler.errPathCapsMissingKey": "第 {line} 行：'=' 之前缺少类型/字段路径",
  "compiler.errPathCapsNotInt":
    "第 {line} 行（'{key}'）：容量须为 1..=65535 整数（实际为 '{val}'）",
  "compiler.errPathCapsBounds":
    "第 {line} 行（'{key}'）：容量 {val} 超出 u16 范围（须为 1..=65535）",

  // MenuBar
  "menu.aria": "应用程序菜单栏",
  "menu.file": "文件",
  "menu.filePresets": "内置与本地 3GPP 预置",
  "menu.fileOpenLocal": "打开本地 ASN.1 路径…",
  "menu.edit": "编辑",
  "menu.editFormatHex": "格式化十六进制码流",
  "menu.editCopyHex": "复制 PDU 十六进制",
  "menu.editCopyPayload": "复制当前序列化载荷",
  "menu.editClearSelection": "取消选中",
  "menu.view": "视图",
  "menu.viewTreePane": "协议树面板",
  "menu.viewPayloadPane": "序列化载荷面板",
  "menu.viewInspectorDock": "底部比特溯源栏",
  "menu.viewExpandAll": "展开全部协议树节点",
  "menu.viewCollapseAll": "折叠协议树至根节点",
  "menu.viewResetLayout": "重置分屏布局",
  "menu.tools": "工具",
  "menu.toolsDecode": "解码 PDU 码流",
  "menu.toolsRuleAper": "编码规则：APER（对齐）",
  "menu.toolsRuleUper": "编码规则：UPER（非对齐）",
  "menu.toolsRecompile": "重新编译 ASN.1 协议",
  "menu.toolsGenerateRust": "生成混合 Rust 编解码器",
  "menu.help": "帮助",
  "menu.helpShortcuts": "快捷键速查…",
  "menu.helpAbout": "关于 VASN Studio…",

  // Toolbar & Panes
  "toolbar.aria": "主工具栏",
  "toolbar.panelTogglesAria": "切换工作区面板显隐",
  "grid.title": "码流网格",
  "grid.pinnedField": "已选中：{field}",
  "inspector.dockTitle": "X.691 比特溯源检视器",
  "inspector.modeLocked": "已选中锁定",
  "inspector.modePreview": "悬停预览",
  "inspector.modeIdle": "空闲",
  "inspector.collapseDock": "折叠比特溯源栏",

  // StatusBar
  "status.schemaStats": "{types} 类型 · {ioc} IOC",
  "status.selected": "已选中",
  "status.preview": "预览",
  "status.ready": "就绪 · 点击任意字段或比特即可锁定选中",
  "status.toggleDockTitle": "显示/隐藏底部 X.691 比特溯源栏 (Ctrl+J)",
  "status.inspectorLabel": "溯源栏",
  "status.light": "浅色",
  "status.dark": "深色",

  // Dialogs
  "dialog.shortcutsTitle": "快捷键速查",
  "dialog.aboutTitle": "关于 VASN Studio",
  "dialog.shortcutSwitchMode": "切换 跟踪解析 / 编译工坊 视图",
  "dialog.shortcutTreeNav": "协议树上下选择、展开或折叠节点",
  "dialog.shortcutReEncode": "将编辑后的载荷重编码为十六进制码流",
  "dialog.aboutDesc":
    "向量化 ASN.1（ITU-T X.680–X.683 / X.691）比特级协议分析、双向跟踪与两层 SIMD 优先混合 Rust 编译工作台。",

  // Scheme A Perspective Menus & Empty Cold-Start Welcome Screen
  "bar.openFiles": "打开 .asn 文件…",
  "bar.openFolder": "打开目录…",
  "bar.noWorkspace": "未打开协议工作区",
  "bar.recommendedRootsGroup": "推荐顶层入口",
  "bar.allExportedTypesGroup": "全部导出类型",
  "menu.fileOpenFiles": "打开 ASN.1 文件…",
  "menu.fileOpenFolder": "打开 ASN.1 目录…",
  "menu.fileOpenManual": "手动输入本地路径…",
  "menu.fileRecent": "最近打开",
  "menu.fileExamples": "示例",
  "menu.fileCloseWorkspace": "关闭当前工作区",
  "menu.trace": "跟踪",
  "menu.build": "编译",
  "menu.buildAddModule": "新建 ASN.1 模块…",
  "menu.viewBuildConfig": "编译配置与 Profile 抽屉",
  "compiler.configDrawerTitle": "编译配置与 Profile",
  "welcome.subtitle":
    "直接选择内置 3GPP 协议或打开本地 ASN.1 文件，开始 APER/UPER 比特级跟踪分析或生成混合 SIMD Rust 编解码器。",
  "welcome.openFiles": "打开 .asn 文件（可多选）…",
  "welcome.openFolder": "打开 ASN.1 目录…",
  "welcome.multiSelectLabel": "多模块提示：",
  "welcome.multiSelectTip":
    "如果协议按模块拆分到多个 .asn 文件（通过 IMPORTS 相互引用），请在文件选择框中按住 Ctrl/Cmd 多选全部相关文件。",
  "welcome.lastDirLabel": "上次打开位置：",
  "welcome.defaultDirLabel": "默认打开目录：",
  "welcome.recentTitle": "最近打开",
  "welcome.clearRecent": "清空",
  "welcome.noRecent": "暂无最近打开记录。打开内置协议或本地 .asn 文件后会显示在这里。",
  "welcome.examplesTitle": "示例",
  "welcome.noExamples": "未检测到示例。",
  "welcome.hexSamplesLabel": "真实信令 .hex 样例：",
  "welcome.hexSamplesNote":
    "~/.vasn/streams 目录下预存了经 Wireshark 验证的真实 3GPP 信令 .hex 码流，打开任意跟踪页签后点击「打开 .hex 文件…」即可直接解码。",
  "welcome.streamsNote":
    "内置 3GPP 信令码流默认预存于 ~/.vasn/streams，在跟踪页签中可直接打开或另存为您自己的 .hex 码流。",

  // Built-in & Custom Protocol Library (~/.vasn/protocols/)
  "protocols.libraryTitle": "内置与常用协议库",
  "protocols.pickerBtn": "内置协议",
  "protocols.pickerTitle": "从 ~/.vasn/protocols 协议库直接加载内置 3GPP 或自定义协议",
  "protocols.builtinSection": "内置 3GPP Rel-17 协议",
  "protocols.customSection": "我的常用协议",
  "protocols.badgeCustom": "自定义",
  "protocols.addCustomShort": "管理 / 添加常用协议",
  "protocols.manageInSettings": "管理协议 / 打开设置…",
  "protocols.noneFound": "~/.vasn/protocols 中尚未检测到协议。",
  "protocols.fileCount": "{count} 个文件",

  // Trace .hex file & Forward Encode
  "trace.openHexFile": "打开 .hex 文件…",
  "trace.openHexFileTitle": "选择本地 .hex / .txt / .bin / .per 码流文件并自动解码",
  "trace.saveHexFile": "另存为码流…",
  "trace.saveHexFileTitle": "将当前码流另存为 .hex 文件（默认保存至 ~/.vasn/streams）(Ctrl+S)",
  "trace.savedStreamNotice": "已保存 {name}",
  "payload.statusReadyEncode": "可正向编码 → Hex",
  "payload.encodeForward": "编码 → Hex",
  "payload.forwardPlaceholder":
    "在上方粘贴十六进制码流（或点击「打开 .hex 文件…」）进行解码，\n也可以直接在此输入 VASN-JSON / XML / ASN.1 报文并点击「编码 → Hex」。",

  // Settings Modal (~/.vasn/)
  "settings.openBtn": "设置",
  "settings.openTitle": "管理 ~/.vasn 用户目录、内置 3GPP 协议及自定义常用协议",
  "settings.menuEntry": "设置与协议库管理…",
  "settings.title": "设置与协议库管理",
  "settings.generalSection": "用户目录与偏好设置",
  "settings.userDirLabel": "用户数据目录：",
  "settings.protocolsDirLabel": "协议存储目录：",
  "settings.streamsDirLabel": "信令码流目录：",
  "settings.streamsHeading": "信令码流存储目录",
  "settings.streamsDefaultHint": "默认：~/.vasn/streams",
  "settings.browseBtn": "浏览…",
  "settings.saveDirBtn": "保存",
  "settings.streamsSavedNotice": "已更新信令码流目录并保存至 ~/.vasn/config.json。",
  "settings.streamsResetNotice": "已恢复默认信令码流目录（~/.vasn/streams）。",
  "settings.appearanceLabel": "外观与语言：",
  "settings.addCustomTitle": "添加常用协议到协议库",
  "settings.copyModeHint": "将校验并拷贝 .asn 文件至 ~/.vasn/protocols/custom/",
  "settings.protoNameLabel": "协议名称",
  "settings.protoNamePlaceholder": "例如：Custom-F1AP 或私有信令协议",
  "settings.ruleAuto": "自动识别（APER / UPER）",
  "settings.defaultRootLabel": "默认根类型（可选）",
  "settings.defaultRootPlaceholder": "留空则按依赖图自动推荐顶层入口",
  "settings.descriptionLabel": "说明备注（可选）",
  "settings.descriptionPlaceholder": "协议简要描述",
  "settings.pickAsnFilesBtn": "选择 .asn 文件（支持多选）…",
  "settings.manualPathsPlaceholder":
    "输入一个或多个 .asn / .asn1 绝对文件路径（每行一条）…",
  "settings.saveCustomBtn": "校验并保存到协议库",
  "settings.noCustomYet":
    "尚未添加自定义常用协议。在上方导入您常用的 .asn 文件后，即可像内置协议一样一键打开。",
  "settings.deleteBtn": "删除",
  "settings.resetBuiltinsBtn": "恢复默认内置协议",
  "settings.addedNotice": "已保存常用协议「{name}」（共 {count} 个文件）至 ~/.vasn/protocols/custom/。",
  "settings.deletedNotice": "已从 ~/.vasn/protocols/custom/ 删除该自定义协议。",
  "settings.resetBuiltinsNotice": "已重新同步 6 套内置 3GPP Rel-17 协议（不影响您的自定义协议）。",
  "settings.navAria": "设置分类导航树",
  "settings.navGroupGeneral": "常规",
  "settings.navGroupProtocols": "协议库",
  "settings.navAppearance": "外观与语言",
  "settings.navStorage": "目录与存储",
  "settings.navBuiltin": "内置 3GPP 协议",
  "settings.navCustom": "我的常用协议",
  "settings.descAppearance": "自定义 VASN Studio 的颜色主题与界面语言，修改后自动保存至 ~/.vasn/config.json。",
  "settings.descStorage": "查看用户配置、3GPP 内置协议、自定义协议库以及信令 .hex 码流存储目录。",
  "settings.descBuiltin": "随软件内置并自动部署至 ~/.vasn/protocols/builtin/ 的 6 套 3GPP Rel-17（V17.5.0）标准协议。",
  "settings.descCustom": "将常用 .asn 文件校验并拷贝至 ~/.vasn/protocols/custom/，随时一键打开。",
  "settings.themeHeading": "明暗模式",
  "settings.persistedInConfig": "实时保存至 ~/.vasn/config.json",
  "settings.themeLightDesc": "低饱和柔和日间浅色（默认）",
  "settings.themeDarkDesc": "哑光护眼低对比深色",
  "settings.paletteHeading": "配色风格",
  "settings.paletteNordicTitle": "北欧岩灰 Nordic",
  "settings.paletteNordicDesc": "与 A1 图标同源的雾钢蓝与灰青",
  "settings.paletteWarmTitle": "暖纸石墨 Warm",
  "settings.paletteWarmDesc": "温润米白与零蓝偏纯石墨炭",
  "settings.paletteSwissTitle": "瑞士单色 Swiss",
  "settings.paletteSwissDesc": "极致去框黑白灰，色彩专注比特流",
  "settings.languageHeading": "界面语言",
  "settings.pathsHeading": "本地数据与资源目录",
  "settings.storageLayoutNote": "内置 3GPP 标准协议存放在 protocols/builtin/，用户添加的常用协议存放在 protocols/custom/，预存及用户另存的 .hex 信令码流存放在 streams/（可在上方自定义目录，升级绝不覆盖）。",
  "settings.dragResizeHint": "拖动标题栏移动 · 拖拽边框调大小",
  "settings.maximizeWin": "最大化窗口",
  "settings.restoreWin": "还原窗口大小",

  // Missing-Module Recovery Diagnostics
  "errors.missingModulesLabel": "检测到缺失的导入模块",
  "errors.addMissingFilesBtn": "补充添加缺失的 .asn 文件…",

  // Multi-Tab Document Workbench
  "tabs.aria": "已打开的工作区页签",
  "tabs.blankTitle": "空白页签",
  "tabs.blankStatus": "空白页签",
  "tabs.untitledTrace": "跟踪页签",
  "tabs.untitledCompiler": "编译页签",
  "tabs.badgeTrace": "跟踪",
  "tabs.badgeCompiler": "编译",
  "tabs.closeTab": "关闭页签",
  "tabs.newTabTooltip": "新建空白页签",
  "tabs.openCount": "{count} 个页签",
  "tabs.openAsLabel": "打开到",
  "tabs.traceTabShort": "跟踪页签",
  "tabs.compilerTabShort": "编译页签",
  "tabs.traceTabTitle": "跟踪页签",
  "tabs.traceTabDesc":
    "空白码流进入 — 粘贴十六进制或打开 .hex 文件即可逐比特解码溯源，也可直接正向编码 JSON/XML/ASN.1。",
  "tabs.compilerTabTitle": "编译页签",
  "tabs.compilerTabDesc":
    "编辑 ASN.1 协议模块、检视 IR/IOC/SIMD 优化提示，并生成两层 SIMD 优先混合 Rust 编解码器。",
  "tabs.emptyTabBtn": "空白进入",
  "tabs.openTraceAction": "跟踪解码",
  "tabs.openCompilerAction": "编译检视",
  "tabs.traceToolbarAria": "跟踪页签工具栏",
  "tabs.compilerToolbarAria": "编译页签工具栏",
  "tabs.openInCompiler": "创建编译工程",
  "tabs.openInCompilerTitle": "基于当前协议创建新的编译工程页签",
  "tabs.openInTrace": "打开跟踪",
  "tabs.openInTraceTitle": "在新的跟踪页签中打开当前编译好的协议以解码/编码",
  "tabs.emptyTraceTitle": "尚未加载 ASN.1 协议",
  "tabs.emptyTraceHint":
    "请点击顶部「+」新建空白页签，选择内置协议或打开本地 .asn 文件以开始 APER/UPER 码流跟踪。",
  "tabs.emptyCompilerTitle": "尚未加载 ASN.1 协议",
  "tabs.emptyCompilerHint":
    "请点击顶部「+」新建空白页签，选择内置协议或打开本地 .asn 文件以检视 IR/SIMD 并生成 Rust 编解码器。",
  "menu.newTabSection": "新建页签",
  "menu.newTraceTab": "新建跟踪页签",
  "menu.newCompilerTab": "新建编译页签",
  "menu.newBlankTab": "新建空白页签",
  "menu.openIntoTabSection": "打开本地 ASN.1 文件",
  "menu.openFilesTrace": "打开 .asn 文件 → 跟踪页签…",
  "menu.openFolderTrace": "打开目录 → 跟踪页签…",
  "menu.openFilesCompiler": "打开 .asn 文件 → 编译页签…",
  "menu.openFolderCompiler": "打开目录 → 编译页签…",
  "menu.closeCurrentTab": "关闭当前页签",
  "menu.closeAllTabs": "关闭全部页签",

  // Diagnostics & Strict / Tolerant Mode
  "diag.modeLabel": "模式",
  "diag.modeAria": "解码错误处理模式",
  "diag.modeStrict": "严格",
  "diag.modeTolerant": "容错",
  "diag.modeStrictTooltip":
    "严格模式（默认 · ITU-T X.691）：\n• 遇到首个解码错误即停止，同时完整保留已解码的部分树与未消费码流\n• 非零 APER 对齐填充 / PDU 尾部填充比特记为 Error\n• 完整 PDU 后的多余尾随字节记为 Error",
  "diag.modeTolerantTooltip":
    "容错模式（所有被容忍的异常统一降级为 Warning）：\n1. 有界容器故障隔离（OpenType / 扩展附加项 / CONTAINING）：保留内部部分子树并标为 Warning，跳过至外层声明边界后继续解码后续 IE\n2. 非零对齐 / 尾部填充比特（X.691 §11.1.4 / §11.1.3）：降级为 Warning 并继续\n3. 完整 PDU 后的多余尾随字节：保留完整协议树并将多余字节记为 Warning",
  "diag.tabLabel": "诊断",
  "diag.statusFailed": "解码失败",
  "diag.statusPartial": "部分解码",
  "diag.statusWarnings": "容错告警",
  "diag.errorCount": "{count} 个错误",
  "diag.warnCount": "{count} 条告警",
  "diag.consumedProgress": "已解码 {consumed}/{total} bit ({pct}%)",
  "diag.jumpToFault": "定位故障",
  "diag.prevDiag": "上一条诊断",
  "diag.nextDiag": "下一条诊断",
  "diag.retryTolerant": "切换容错模式重试",
  "diag.severityError": "ERROR",
  "diag.severityWarning": "WARNING",
  "diag.expected": "期望",
  "diag.actual": "实际",
  "diag.suggestion": "排查建议",
  "diag.bitContext": "故障比特上下文",
  "diag.callStack": "ASN.1 调用栈",
  "diag.containerBounds": "容器范围 [{start}..{end})",
  "diag.bitPosShort": "Bit #{bit} · 字节 {byte}:b{bitInByte}",
  "diag.emptyTitle": "无解码错误或告警",
  "diag.emptyHint": "当前码流已严格遵循 ITU-T X.691 完整解析，未发现异常。",
  "diag.emptyNoTraceHint": "解码十六进制 PDU 后，将在此展示比特级诊断、调用栈与 X.691 故障分析。",
  "diag.treeFailedRootTitle": "解码在根类型处中断",
  "diag.treeFailedRootHint": "请查看右侧「诊断」面板的故障详情，以及中间码流网格中的高亮故障字节。",
  "diag.legendError": "故障",
  "diag.legendWarn": "告警",
  "diag.legendUnconsumed": "未解码",
  "diag.byteFaultTooltip": "字节 {index} (0x{hex}) · {severity}：{message}",
  "diag.byteUnconsumedTooltip": "字节 {index} (0x{hex}) · 未解码尾随字节",
  "diag.unconsumedBit": "未解码比特",
  "diag.unconsumedAfterStop": "位于中断点 Bit #{consumed} 之后（+{delta} bit）",
  "diag.copyReport": "复制报告",
  "diag.statusBarFailed": "✕ 解码失败（{errors} 错误）",
  "diag.statusBarPartial": "✕ 部分解码 {consumed}/{total}b",
  "diag.statusBarWarnings": "⚠ 容错告警（{warnings}）",
  "payload.statusPartial": "部分解码结果（编辑修正后可重编码）",

  // Wave 2 — 编译工作台重构（编译配置方案、类型与优化分析、优化情况一览、虚拟化 Rust 视图）
  "compiler.profilePanelTitle": "编译配置",
  "compiler.profileBuiltinDefault": "默认 · 内存池化 / 开 SIMD / 无热点",
  "compiler.profileBuiltinDesc":
    "内置默认策略：BumpArena 内存池，开启 SIMD 自动展开，不额外固定热点类型。",
  "compiler.profileSelectAria": "选择编译配置方案",
  "compiler.profileSave": "保存",
  "compiler.profileSaveAs": "另存为",
  "compiler.profileDelete": "删除",
  "compiler.profileSaveAsNamePlaceholder": "配置方案名称（如 UPER-低时延）",
  "compiler.profileSaveAsDescPlaceholder": "方案说明（可选）",
  "compiler.profileConfirmSave": "确认保存",
  "compiler.profileSavedNotice": "已保存配置方案「{name}」",
  "compiler.profileDeletedNotice": "已删除配置方案「{name}」",
  "compiler.profileTabStructure": "结构与内存",
  "compiler.profileTabMemory": "内存分配",
  "compiler.profileTabOpt": "展开优化",
  "compiler.profileTabCost": "成本模型",
  "compiler.profileTabJson": "JSON 配置",
  "compiler.rootsListLabel": "编译入口 Roots",
  "compiler.rootsListTipTitle": "编译入口 Roots（1..N）",
  "compiler.rootsListTipLine1":
    "指定一个或多个顶层 ASN.1 入口类型，编译生成到同一份 Rust 代码中；共享子类型自动去重，不会重复生成。",
  "compiler.rootsListTipLine2":
    "生成 Rust 代码前至少需配置 1 个入口类型；内置默认预设不预填任何 Root，由用户按业务协议自行添加。",
  "compiler.rootsClear": "清空",
  "compiler.rootsEmptyHint":
    "尚未配置入口类型，点击上方「+ 添加」或在右侧列表点击「+ Root」添加。",
  "compiler.rootUnknownBadge": "未知",
  "compiler.rootRemoveTitle": "移除入口「{name}」",
  "compiler.rootPickerTitle": "添加编译入口 Roots",
  "compiler.rootPickerSearchPlaceholder": "搜索类型名或模块名…",
  "compiler.rootPickerEmpty": "未找到匹配的 ASN.1 类型。",
  "compiler.rootPickerCandidateTag": "入口候选",
  "compiler.rootPickerMoreHint":
    "还有 {count} 个类型未展示，请输入关键字进一步筛选。",
  "compiler.rootPickerSelectedCount": "已选 {count} 项",
  "compiler.rootPickerConfirm": "确定",
  "compiler.codegenOptionsLabel": "代码生成选项",
  "compiler.apiExportAllLabel": "导出全部可达类型 API",
  "compiler.apiExportAllTipTitle": "公开 Rust 编解码 API 范围（--api）",
  "compiler.apiExportAllTipLine1":
    "默认不勾选（roots）：仅对已配置的编译入口 Roots 暴露 pub fn decode_pdu / encode_pdu，保持极简公开接口与更小的 .text 体积。",
  "compiler.apiExportAllTipLine2":
    "勾选（all）：为全部可达的名义结构体与枚举暴露 pub fn decode_pdu / encode_pdu。",
  "compiler.flattenIeLabel": "3GPP ProtocolIE 扁平化",
  "compiler.flattenIeTipTitle": "3GPP APER ProtocolIE 结构扁平化",
  "compiler.flattenIeTipLine1":
    "自动将 3GPP S1AP / X2AP / NGAP / XnAP 的 ProtocolIE-Container、ProtocolExtensionContainer、choice-Extensions 与顶层 PDU 信封扁平化为直接 Rust 字段。",
  "compiler.flattenIeTipLine2":
    "仅 APER 生效；切换到 UPER 时会自动跳过，不会改写已保存的配置方案。",
  "compiler.flattenUperNote": "仅 APER 生效（当前 UPER 自动跳过）",
  "compiler.flattenStatsNote":
    "已扁平化：{containers} 容器 · {exts} 扩展容器 · {choices} 选择扩展 · {envelopes} 信封 · 消除 {suppressed} 包装类",
  "compiler.errNoRootsConfigured":
    "生成 Rust 代码前，请先在「编译配置 → 结构与内存」中至少添加 1 个编译入口 Root。",
  "compiler.explorerNoRootsBanner":
    "尚未配置编译入口 Root，当前展示全量类型以便浏览与选择；添加 1 个或多个入口后将自动执行可达性与优化分析。",
  "compiler.explorerUnknownRootsBanner":
    "有 {count} 个已配置入口在当前协议工作区中不存在（{names}）。",
  "compiler.explorerUnknownHotTypesBanner":
    "有 {count} 个热点类型不存在或从当前入口不可达（{names}）——生成 Rust 代码时将严格报错。",
  "compiler.rootsAddBtn": "添加入口",
  "compiler.filterFlattened": "已扁平化",
  "compiler.actionAddRoot": "+ Root",
  "compiler.actionRemoveRoot": "✓ Root",
  "compiler.actionAddRootTitle": "将「{name}」设为编译入口 Root",
  "compiler.actionRemoveRootTitle": "将「{name}」移出编译入口 Roots",
  "compiler.badgeSuppressed": "已消除",
  "compiler.optRowRoots": "编译入口 (Roots)",
  "compiler.optRowApiExport": "公开 API 入口",
  "compiler.optRowApiExportRootsDesc": "仅编译入口 Roots（--api=roots）",
  "compiler.optRowApiExportAllDesc": "全部可达名义类型（--api=all）",
  "compiler.optRowFlattenIe": "3GPP ProtocolIE 扁平化",
  "compiler.optRowFlattenIeDesc":
    "{containers} L2 容器 · {exts} L3 扩展 · {emptyExts} 空扩展 · {choices} 选择扩展 · {envelopes} 信封（消除 {suppressed} 个包装类）",
  "compiler.memoryPolicyLabel": "容器内存策略",
  "compiler.memoryModePool": "全部内存池化",
  "compiler.memoryModeStaticHybrid": "静态混合方式",
  "compiler.memoryPoolCardTitle":
    "全部列表采用零堆分配 BumpArena 内存池切片（&'a [T]）",
  "compiler.memoryPoolCardDesc":
    "所有 SEQUENCE OF / SET OF 列表均按需从 BumpArena 内存池动态借用切片，无静态元素上限或截断风险。",
  "compiler.memoryAutoThresholdLabel": "规格阈值自动静态化",
  "compiler.memoryAutoThresholdSub": "SIZE 上限 ≤ N",
  "compiler.memoryAutoThresholdHint": "0 = 仅人工指定",
  "compiler.memoryAutoThresholdTipTitle": "规格阈值自动静态化（SIZE 上限 ≤ N）",
  "compiler.memoryAutoThresholdTipLine1":
    "非可扩展且 ASN.1 SIZE 上限在 1..=N 范围内的列表，将按协议实际规格上限自动静态化为 FixedVec<T, UB>（绝不截断更大列表）。",
  "compiler.memoryAutoThresholdTipLine2":
    "更大、无上界或可扩展（...）列表自动回退为内存池切片；设为 0 则关闭自动静态化，仅对下方人工指定路径生效。",
  "compiler.memoryPolicyTipTitle": "容器内存策略说明",
  "compiler.memoryPolicyTipLine1":
    "全部内存池化：所有 SEQUENCE OF / SET OF 列表均使用 BumpArena 内存池切片（&'a [T]），零堆分配且无固定容量上限。",
  "compiler.memoryPolicyTipLine2":
    "静态混合方式：将满足阈值的小定界列表（SIZE 上限 ≤ N）及人工指定路径静态化为内联 FixedVec<T, N>，其余列表自动回退内存池。",
  "compiler.pathCapsLabel": "定长列表规格控制（优先生效）",
  "compiler.pathCapsTipTitle": "定长列表规格控制（最高优先级）",
  "compiler.pathCapsTipLine1":
    "以最高优先级覆盖上方规格阈值。每行一条，支持最近的 NamedType / NamedType.member 路径格式（如 S1SetupRequest.protocolIEs = 16）。",
  "compiler.pathCapsTipLine2":
    "未配置的路径遵循上方规格阈值自动静态化规则，不满足时自动回退为 BumpArena 内存池切片。",
  "compiler.pathCapsTipLine3":
    "SIMD 说明：将符合条件的定宽列表静态化为内联 FixedVec 后，可更好释放 UPER BatchInt / BatchStruct 向量化批处理加速。",
  "compiler.optSimdAutoLabel": "SIMD 自动识别展开",
  "compiler.optSimdAutoTipTitle": "SIMD 自动识别展开",
  "compiler.optSimdAutoTipLine1":
    "自动扫描协议结构中的高收益 SIMD 算子（FixedBitWindow、跨层窗口、BatchStruct、SparsePreamble、BatchInt），仅对满足收益阈值的类型自动特化展开。",
  "compiler.optSimdAutoTipLine2":
    "未命中或冷路径收益不足的类型保持共享码表驱动，控制生成代码体积。",
  "compiler.optHotEnableLabel": "启用热点路径展开",
  "compiler.optHotTipTitle": "热点路径特化展开",
  "compiler.optHotTipLine1":
    "从指定的核心 ASN.1 类型出发，沿必选/热路径向下展开至设定深度（1..=16），消除表驱动调度开销。",
  "compiler.optHotTipLine2":
    "罕见的 OPTIONAL 与扩展（...）分支默认保持冷路径/查表，避免代码体积膨胀。",
  "compiler.optHotTypesLabel": "热点类型",
  "compiler.optHotTypesPlaceholder":
    "逗号或换行分隔，例如：S1AP-PDU, InitiatingMessage",
  "compiler.optHotDepthLabel": "展开深度",
  "compiler.optHotUnknownWarn":
    "有 {count} 个热点类型不存在或从当前入口不可达（{names}）。生成代码时会严格报错阻断。",
  "compiler.optCostTitle": "高级成本模型阈值",
  "compiler.optCostCustomizedBadge": "{count} 项自定义",
  "compiler.optCostResetBtn": "恢复默认",
  "compiler.optCostColParam": "参数",
  "compiler.optCostColDefault": "默认",
  "compiler.optCostColRange": "范围",
  "compiler.optCostColValue": "当前值",
  "compiler.optCostSummaryDefault": "共 {total} 项阈值 · 均为默认",
  "compiler.optCostSummaryCustom": "已自定义 {customized} / {total} 项",
  "compiler.optCostResetRowTitle": "将「{name}」恢复为默认值",
  "compiler.optCostRatioNumAria": "覆盖率分子",
  "compiler.optCostRatioDenAria": "覆盖率分母",
  "compiler.optCostGroupColdGate": "冷展开收益门控",
  "compiler.optCostGroupBitSparse": "位窗与稀疏扫描",
  "compiler.optCostGroupHotInlineSroa": "热点传播、内联与 SROA",
  "compiler.optCostMaxColdRootFields": "冷展开根字段上限",
  "compiler.optCostMaxColdRootFieldsTip":
    "冷路径自动展开（FixedBitWindow / SparsePreamble）允许的最大根字段数（0..=1024，默认 24；满足覆盖率门控时可豁免）。",
  "compiler.optCostMinSavedReads": "最小节省位读取数",
  "compiler.optCostMinSavedReadsTip":
    "冷路径 FixedBitWindow 自动展开所需的最少节省位读取次数（1..=64，默认 2）。",
  "compiler.optCostMinCoverageRatio": "最小位窗覆盖率",
  "compiler.optCostMinCoverageRatioTip":
    "顶层字段覆盖率分数 num/den（0 <= num <= den，1 <= den <= 1000，默认 1/3）；满足时可豁免冷展开根字段上限。",
  "compiler.optCostMinSparseRun": "最小稀疏可选连续段",
  "compiler.optCostMinSparseRunTip":
    "触发 SparsePreamble 稀疏跳跃扫描的最少连续 OPTIONAL/DEFAULT 根字段数（2..=256，默认 8）。",
  "compiler.optCostMaxCrossLayerDepth": "跨层位窗最大深度",
  "compiler.optCostMaxCrossLayerDepthTip":
    "FixedBitWindow / TableBitWindow 跨层拉平嵌套定宽 SEQUENCE 的最大层数（1..=8，默认 4）。",
  "compiler.optCostMaxHotIocEntries": "热点 IOC 传播上限",
  "compiler.optCostMaxHotIocEntriesTip":
    "热点 BFS 自动穿透 OpenType IOC 集合的最大条目数（0..=1024，默认 16）。",
  "compiler.optCostMaxInlineSeq": "热点 SEQ 强制内联上限",
  "compiler.optCostMaxInlineSeqTip":
    "热点无扩展非递归 SEQUENCE/SET 标注 #[inline(always)] 的最大根字段数（0..=256，默认 8）。",
  "compiler.optCostMaxInlineChoice": "热点 CHOICE 强制内联上限",
  "compiler.optCostMaxInlineChoiceTip":
    "热点无扩展非递归 CHOICE 标注 #[inline(always)] 的最大分支数（0..=256，默认 4）。",
  "compiler.optCostMaxSroaDepth": "SROA 分析最大深度",
  "compiler.optCostMaxSroaDepthTip":
    "UPER 纯寄存器 SROA 位写器资格判定的最大递归深度（0..=16，默认 8）。",
  "compiler.optCostMaxSroaWrapperDepth": "SROA 包装转发深度",
  "compiler.optCostMaxSroaWrapperDepthTip":
    "UPER 单字段包装 SEQUENCE 转发至内层 SROA encode_pdu 的最大层数（0..=16，默认 4）。",
  "compiler.optCostGroupAutoLoopChoice": "自动展开：列表循环体与 CHOICE（P4/P5）",
  "compiler.optCostGroupAutoRootEnvelope": "自动展开：PDU 顶层信封（P6）",
  "compiler.optCostGroupAutoInline": "自动展开内联上限",
  "compiler.optCostMaxAutoSeqOfElemFields": "列表元素最大根字段数",
  "compiler.optCostMaxAutoSeqOfElemFieldsTip":
    "P4 自动展开 SEQUENCE OF / FlatSingleIeList 循环体结构体允许的最大根字段数（0 表示关闭 P4；0..=64，默认 12）。",
  "compiler.optCostMaxAutoSeqOfChildDepth": "列表子结构传播深度",
  "compiler.optCostMaxAutoSeqOfChildDepthTip":
    "P4 循环体结构体内向内联子 SEQUENCE/SET 传播展开的最大深度（0 仅展开直接元素；0..=4，默认 2）。",
  "compiler.optCostMaxAutoChoiceArms": "自动 CHOICE 最大分支数",
  "compiler.optCostMaxAutoChoiceArmsTip":
    "P5/P6 自动展开 CHOICE 允许的最大根/扩展分支数（0 表示关闭 CHOICE 与顶层信封自动展开；0..=64，默认 16）。",
  "compiler.optCostMaxAutoChoiceArmZeroExtFields": "无扩展 CHOICE 分支字段上限",
  "compiler.optCostMaxAutoChoiceArmZeroExtFieldsTip":
    "P5 提升零扩展内联 CHOICE 根分支 SEQUENCE 允许的最大根字段数（受顶层结构体字段上限约束；0..=64，默认 6）。",
  "compiler.optCostMaxAutoFlatContainerChoiceArms": "扁平容器内 CHOICE 分支上限",
  "compiler.optCostMaxAutoFlatContainerChoiceArmsTip":
    "APER FlatIeContainer 内直接引用的小型 CHOICE 允许的最大根分支数（受自动 CHOICE 最大分支数约束；0..=64，默认 8）。",
  "compiler.optCostMaxAutoRootEnvelopeDepth": "顶层信封 BFS 最大深度",
  "compiler.optCostMaxAutoRootEnvelopeDepthTip":
    "P6 从导出 PDU 根（CHOICE 或 1–2 字段包装 SEQUENCE）出发的信封 BFS 最大深度（0 表示关闭 P6；0..=12，默认 6）。",
  "compiler.optCostMaxAutoRootStructFields": "顶层结构体最大根字段数",
  "compiler.optCostMaxAutoRootStructFieldsTip":
    "P6 顶层信封路径或 P5 CHOICE 直接内联根分支上紧凑 SEQUENCE/SET 允许的最大根字段数（0..=64，默认 12）。",
  "compiler.optCostMaxAutoRootBodyHops": "顶层消息体最大跳数",
  "compiler.optCostMaxAutoRootBodyHopsTip":
    "P6 顶层信封 BFS 离开 CHOICE/包装层后允许继续深入消息体结构体的最大跳数（0..=8，默认 2）。",
  "compiler.optCostMaxAutoRootBodyTotalFields": "顶层消息体总字段数下限",
  "compiler.optCostMaxAutoRootBodyTotalFieldsTip":
    "P6 消息体结构体允许的总字段数（含外提 #[cold] 扩展字段）保底上限（0..=256，默认 32）。",
  "compiler.optCostMaxAutoInlineSeqFields": "AUTO SEQ 保持内联字段上限",
  "compiler.optCostMaxAutoInlineSeqFieldsTip":
    "AUTO（非 HOT）SEQUENCE/SET 在强制标记 #[inline(never)] 防止调用点代码膨胀前允许的最大根字段数（0..=64，默认 12）。",
  "compiler.optCostMaxAutoInlineNonUnitFields": "AUTO 非单元枚举字段上限",
  "compiler.optCostMaxAutoInlineNonUnitFieldsTip":
    "非 SIMD 的 AUTO SEQUENCE/SET 在强制标记 #[inline(never)] 前允许的最大非单元枚举根字段数（0..=64，默认 4）。",
  "compiler.optCostMaxAutoInlineChoiceArms": "AUTO CHOICE 保持内联分支上限",
  "compiler.optCostMaxAutoInlineChoiceArmsTip":
    "AUTO（非 HOT）CHOICE 在强制标记 #[inline(never)] 前允许的最大根分支数（0..=64，默认 2）。",
  "compiler.optStatusPureTable":
    "当前未启用任何展开，将全量采用共享码表驱动（极小代码体积）",
  "compiler.optStatusSimdOnly":
    "自动识别并展开高收益 SIMD 算子，其余类型保持共享码表驱动",
  "compiler.optStatusHotOnly":
    "仅对 {count} 个热点类型（深度 {depth}）特化展开，SIMD 自动识别已关闭",
  "compiler.optStatusHotNoTypes":
    "已启用热点路径展开，但尚未填写热点类型（当前退化为共享码表驱动）",
  "compiler.optStatusBoth":
    "自动展开高收益 SIMD 算子 + {count} 个热点类型（深度 {depth}），其余共享码表",
  "compiler.optStatusSimdHotEmpty":
    "自动展开高收益 SIMD 算子（热点路径已启用，尚未添加热点类型）",
  "compiler.jsonErrorPrefix": "JSON 校验失败：{error}",
  "compiler.jsonFormatBtn": "格式化 JSON",
  "compiler.asnJumpIndicator": "已定位 {file}:{line}",

  "compiler.tabExplorer": "类型与优化分析",
  "compiler.explorerSearchPlaceholder": "搜索类型名、模块、算子、决策原因…",
  "compiler.explorerReachableOnly": "仅当前入口可达",
  "compiler.filterAll": "全部",
  "compiler.filterUnrolled": "已展开",
  "compiler.filterSimd": "命中 SIMD",
  "compiler.filterHot": "热点路径",
  "compiler.filterBlocked": "被阈值拦截",
  "compiler.filterSeqOf": "列表 (SEQ OF)",
  "compiler.filterIoc": "IOC 分发表",
  "compiler.colTypeName": "类型名",
  "compiler.colKindBits": "类别 / 位宽",
  "compiler.colStrategy": "执行策略",
  "compiler.colOpsStatus": "命中算子 / 状态",
  "compiler.colActions": "操作",
  "compiler.colIocDispatch": "分发方式",
  "compiler.colIocCount": "条目数",
  "compiler.colIocStatus": "状态",
  "compiler.colIocSampleKeys": "示例键",
  "compiler.actionPinHot": "加入热点路径",
  "compiler.actionUnpinHot": "移出热点路径",
  "compiler.actionSetCap": "+ 设规格",
  "compiler.actionCapAdded": "✓ 已设规格",
  "compiler.actionCapSetTitle": "将「{path} = 16」添加到定长列表规格控制",
  "compiler.jumpToAsnTitle": "跳转到 ASN.1 源码定义 {file}:{line}",
  "compiler.unreachableTag": "未可达",
  "compiler.blockedTag": "已拦截",
  "compiler.detailTitle": "类型详情透视",
  "compiler.detailDecision": "决策说明",
  "compiler.detailBlocked": "拦截原因",
  "compiler.detailMembers": "成员结构（{count}）",
  "compiler.detailNoMembers": "基础类型或别名，无复合子成员。",
  "compiler.colMemberName": "成员名",
  "compiler.colMemberType": "类型",
  "compiler.colMemberAttrs": "属性",
  "compiler.colMemberBits": "位宽",
  "compiler.colMemberOp": "归属算子",
  "compiler.noIocMatch": "没有匹配筛选条件的 IOC 分发表。",

  "compiler.optSummaryTitle": "优化情况一览",
  "compiler.optSummaryCompact":
    "{total} 类型（展开 {unrolled} / 查表 {table}）· 命中 {simd} 处 SIMD",
  "compiler.optSummaryColItem": "优化项",
  "compiler.optSummaryColCount": "数量",
  "compiler.optSummaryColDesc": "说明",
  "compiler.optRowTable": "共享码表驱动 (Table)",
  "compiler.optRowTableDesc": "紧凑共享运行时码表，极小代码体积",
  "compiler.optRowUnrolled": "特化展开 (Unrolled)",
  "compiler.optRowUnrolledDesc":
    "仅 HOT {hotOnly} / 仅 SIMD {simdOnly} / HOT+SIMD {both}",
  "compiler.optRowFixedWin": "FixedBitWindow",
  "compiler.optRowFixedWinDesc": "定宽字段融合窗口（含跨层 {cross} 处）",
  "compiler.optRowBatchStruct": "BatchStruct",
  "compiler.optRowBatchStructDesc": "UPER 定宽结构体列表 SIMD 批处理",
  "compiler.optRowSparsePreamble": "SparsePreamble",
  "compiler.optRowSparsePreambleDesc": "位图 tzcnt 跳过 ≥8 个连续可选字段",
  "compiler.optRowBatchInt": "BatchInt",
  "compiler.optRowBatchIntDesc": "受限整数列表向量化批解包",
  "compiler.optRowBlocked": "SIMD 未生效",
  "compiler.optRowBlockedDesc": "因冷路径收益阈值或开关未触发",
  "compiler.editSource": "编辑源码",
  "compiler.doneEditing": "完成编辑",
  "compiler.asnSearchPlaceholder": "搜索 ASN.1 源码（Enter / Shift+Enter）…",
  "compiler.asnSearchAria": "搜索 ASN.1 源码",
  "compiler.sourceViewerAria": "{filename} 的 ASN.1 源码视图",
  "compiler.rustSearchPlaceholder":
    "搜索生成的 Rust 代码（Enter / Shift+Enter）…",
  "compiler.rustSearchAria": "搜索生成的 Rust 代码",
  "compiler.rustSearchPrev": "上一处匹配 (Shift+Enter)",
  "compiler.rustSearchNext": "下一处匹配 (Enter)",
  "compiler.rustSearchClear": "清空搜索",

  "settings.profilesHeading": "编译配置方案目录",
  "settings.profilesDefaultHint": "默认：~/.vasn/profiles",
  "settings.profilesSavedNotice":
    "已更新编译配置方案目录并保存至 ~/.vasn/config.json。",
  "settings.profilesResetNotice":
    "已恢复默认编译配置方案目录（~/.vasn/profiles）。",
};

export const TRANSLATIONS: Record<Locale, Record<TranslationKey, string>> = {
  en: EN_TRANSLATIONS,
  zh: ZH_TRANSLATIONS,
};

export const SPAN_ROLE_LABELS: Record<Locale, Record<SpanRoleName, string>> = {
  en: {
    value: "Value Bits",
    opt_bitmap: "Optional/Default Preamble",
    ext_marker: "Extension Marker",
    ext_bitmap_length: "Ext Bitmap Length",
    ext_bitmap: "Extension Presence Bitmap",
    choice_index: "CHOICE Index",
    length: "Length Determinant",
    align_pad: "APER Alignment Padding",
    open_type_length: "Open Type Octet Length",
    fragment_length: "Fragment Length Header",
    pdu_pad: "Trailing PDU Padding",
  },
  zh: {
    value: "值比特",
    opt_bitmap: "可选/默认前导位图",
    ext_marker: "扩展标记",
    ext_bitmap_length: "扩展位图长度",
    ext_bitmap: "扩展存在位图",
    choice_index: "CHOICE 索引",
    length: "长度指示符",
    align_pad: "APER 字节对齐填充",
    open_type_length: "OpenType 字节长度",
    fragment_length: "分片长度头",
    pdu_pad: "PDU 尾部填充",
  },
};

function interpolate(template: string, params?: TranslationParams): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    Object.prototype.hasOwnProperty.call(params, name)
      ? String(params[name])
      : match,
  );
}

/**
 * Translate a UI message key with optional `{placeholder}` substitution.
 * Defaults to `"en"` when called outside React context without an explicit locale.
 */
export function t(
  key: TranslationKey,
  params?: TranslationParams,
  locale: Locale = "en",
): string {
  const dict = TRANSLATIONS[locale] ?? TRANSLATIONS.en;
  const template = dict[key] ?? TRANSLATIONS.en[key] ?? key;
  return interpolate(template, params);
}

/**
 * Return the localized display label for any of the 11 X.691 `SpanRoleName` values.
 */
export function roleLabelForLocale(role: SpanRoleName, locale: Locale): string {
  const map = SPAN_ROLE_LABELS[locale] ?? SPAN_ROLE_LABELS.en;
  return map[role] ?? SPAN_ROLE_LABELS.en[role] ?? role;
}

export function loadInitialLocale(): Locale {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      const saved = window.localStorage.getItem(LOCALE_STORAGE_KEY);
      if (saved === "en" || saved === "zh") return saved;
    }
  } catch {
    // ignore storage restrictions
  }
  return "en";
}

export interface I18nContextValue {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  toggleLocale: () => void;
  t: (key: TranslationKey, params?: TranslationParams) => string;
  roleLabel: (role: SpanRoleName) => string;
}

const I18nContext = createContext<I18nContextValue>({
  locale: "en",
  setLocale: () => {},
  toggleLocale: () => {},
  t: (key, params) => t(key, params, "en"),
  roleLabel: (role) => roleLabelForLocale(role, "en"),
});

export interface I18nProviderProps {
  children: ReactNode;
  initialLocale?: Locale;
}

export function I18nProvider({ children, initialLocale }: I18nProviderProps) {
  const [locale, setLocaleState] = useState<Locale>(
    () => initialLocale ?? loadInitialLocale(),
  );

  useEffect(() => {
    if (typeof document !== "undefined") {
      document.documentElement.lang = locale;
      document.title = t("app.documentTitle", undefined, locale);
    }
    try {
      if (typeof window !== "undefined" && window.localStorage) {
        window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
      }
    } catch {
      // ignore storage restrictions
    }
  }, [locale]);

  const setLocale = useCallback((next: Locale) => {
    setLocaleState(next);
  }, []);

  const toggleLocale = useCallback(() => {
    setLocaleState((prev) => (prev === "en" ? "zh" : "en"));
  }, []);

  const boundT = useCallback(
    (key: TranslationKey, params?: TranslationParams) => t(key, params, locale),
    [locale],
  );

  const boundRoleLabel = useCallback(
    (role: SpanRoleName) => roleLabelForLocale(role, locale),
    [locale],
  );

  const value = useMemo<I18nContextValue>(
    () => ({
      locale,
      setLocale,
      toggleLocale,
      t: boundT,
      roleLabel: boundRoleLabel,
    }),
    [locale, setLocale, toggleLocale, boundT, boundRoleLabel],
  );

  return createElement(I18nContext.Provider, { value }, children);
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
