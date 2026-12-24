# How Mirage looks

Mirage is quiet, so that the code stands out.

- **No accent color.** Surfaces, text and buttons are shades of one gray. Color is only used where it carries meaning: syntax, taken and untaken jumps, warnings. Every color is in `theme.rs`, in a light and a dark variant.
- **Text is the drawing material.** The mark, the graphs, the call tree, progress bars and checkboxes such as `[x]` are made of characters in Geist Mono. A graph on screen is the same graph that **Copy as text** copies.
- **Two typefaces.** Geist for the interface, Geist Mono for code and addresses. Geist Pixel is only for the name on the start page and for the titles of the guide and the site. All are inside the program, so they look the same on every system.
- **Hairlines instead of boxes.** Panes are split by one thin line. Only things that float, such as the search and dialogs, have a border and a shadow.
- **Room for the program.** The window has no toolbar on macOS. `parts.rs` holds the few controls that screens share.
- **One way in.** Everything can be found with Cmd K. A key that does the same is shown next to it.
- **Short words.** Buttons say what they do. A screen without content says what to do next.

## The mark

Two peaks above a horizon and their reflection, which breaks up like a mirage over hot ground. The peaks form an M. On the start page the reflection drifts. `art.rs` draws it as text, `packaging/Icon.swift` as the app icon and `site/icon.svg` for the web.

## The window

- **Menu bar:** on macOS, every command with its key. `menubar.rs` builds it from the commands and keeps it up to date with what can be done. What cannot be done is gray.
- **Title bar:** the file, the open view, back and forward, and the search. Mirage draws it itself. Windows and Linux have no menu bar, so there it also has the main actions, a row with the views, and the caption buttons.
- **Strip:** the whole program in one line. Shades tell code, library functions, data and text apart, and a mark shows where you are.
- **Left:** every function, with a filter.
- **Middle:** the open view, usually assembly next to C.
- **Right:** details of what is selected, a conversation with an assistant, or the debugger.
- **Bottom:** where you are, and what goes on or waits, such as `[stopped]` or `[3 proposals]`.

Narrow windows drop the side panes first. Long names end in an ellipsis.
