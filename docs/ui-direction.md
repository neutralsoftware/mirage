# Mirage UI Direction

Based on the three attached reference screenshots (T3 Code, Ask, and Aside), Mirage v0.1 should adopt a **dark-mode-first**, lightweight, modern desktop aesthetic that avoids heavy legacy reverse-engineering chrome.

## Visual Language
- **Dark-mode first:** Layered neutral charcoal/graphite surfaces with subtle elevation shifts rather than loud borders or saturated backgrounds.
- **Hairline dividers:** Thin, low-contrast 1px separators between sidebar, split code panes, breadcrumb bar, and proposal drawer.
- **Soft rounded active pills:** Rounded selection highlights in the virtualized function sidebar and active tab/toggle indicators.
- **Uncluttered breadcrumb top bar:** Minimal top chrome showing binary name, format/arch badge, active function address/symbol, and quick view toggles (Raw vs. Annotated C, proposal drawer).
- **Centered floating Command Palette (`Cmd/Ctrl+K`):** Clean modal search bar inspired by the centered rounded input aesthetic for jumping to addresses/symbols, toggling annotations, and triggering re-decompile.
- **Generous breathing room & crisp typography:** Monospace alignment for disassembly columns (`address | bytes | mnemonic | operands`) and decompiled C; clean sans-serif UI chrome.

## Layout
1. **Left Sidebar:** Virtualized function list with instant fuzzy filtering and origin/rename indicators.
2. **Center Split Pane:** Synchronized **Disassembly** and **Decompiled C** panes with clear distinction between engine ground truth and inferred ABI/type overlays.
3. **Bottom / Right Drawer:** Pending AI proposals rendered as a clean git-style diff with explicit **Accept**, **Reject**, and **Undo/Redo** actions.

## Architectural Boundary
- `mirage-app` (`gpui`) must **never** couple directly to `ghidra-decompiler`.
- All binary loading, disassembly, decompilation, call-graph extraction, and SQLite I/O run off the UI thread over channels/worker threads, surfacing lightweight loading states.
