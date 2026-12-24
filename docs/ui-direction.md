# How Mirage looks

Mirage is dark glass over your desktop. The glass is quiet, so that the code stands out.

- **Everything floats.** The title bar, the views and the tools are pills. Panes are sheets of glass with a double edge: a frame that catches the light, and the content set into it. `glass.rs` draws all of them, so that they stay the same everywhere.
- **Clear, but readable.** The desktop shines through between the panes and only faintly behind the code. **Settings → Clear window** turns that off.
- **One color for one thing.** Surfaces, text and buttons are shades of one gray. Ember orange marks the place where you are, and nothing else. Other colors only appear where they carry meaning: syntax, taken and untaken jumps, warnings. Every color is in `theme.rs`, in a light and a dark variant.
- **One metal button.** The most important button of a screen has a rim of polished metal. There is never a second one that competes with it.
- **Rulers.** Lists have the marks of a ruler at their side. The mark of the chosen row reaches furthest, and those around it lean towards it.
- **Text is the drawing material.** The mark, the graphs and the call tree are made of characters in Geist Mono. A graph on screen is the same graph that **Copy as text** copies.
- **Two typefaces.** Geist for the interface, Geist Mono for code and addresses. Geist Pixel is only for the name on the start page and for the titles of the guide and the site. All are inside the program, so they look the same on every system.
- **One way in.** Everything can be found with Cmd K. A key that does the same is shown next to it.
- **Short words.** Buttons say what they do. A screen without content says what to do next.

## The mark

Two peaks above a horizon and their reflection, which breaks up like a mirage over hot ground. The peaks form an M. On the start page the reflection drifts. `art.rs` draws it as text, `packaging/Icon.swift` as the app icon and `site/icon.svg` for the web.

## The window

- **Title bar:** back and forward, the search and the main actions. Mirage draws it itself, also on Windows, where it includes the caption buttons.
- **Views:** one pill with every view, and how much there is in it.
- **Strip:** the whole program in one line. Shades tell code, library functions, data and text apart, and a mark shows where you are.
- **Left:** every function, with a filter.
- **Middle:** the open view, usually assembly next to C.
- **Right:** details of what is selected, a conversation with an assistant, or the debugger.
- **Bottom:** where you are.

Narrow windows drop the side panes first. Long names end in an ellipsis.
