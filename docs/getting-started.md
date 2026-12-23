# Getting started with Mirage

Mirage shows you what a compiled program does. It reads Windows, Linux and macOS programs, turns machine code back into C and lets you name and annotate what you find. It never runs the program.

## Open a program

Drop a file on the window, press Cmd O, or paste a path into the search field. No file at hand? Choose **Try the sample**.

Your names, types and comments are saved as you make them, in a `.mirage.sqlite` file next to the program. The program itself is never changed. Everything you opened before is on the start page.

## Find your way

`main` opens first when Mirage can find it. These three keys take you almost everywhere:

| Key | What it does |
| --- | --- |
| Cmd K | Search functions, strings, types and commands |
| Enter | Follow what is under the cursor |
| Esc | Go back |

The list on the left holds every function. The letter in front tells where its name comes from: D is debug information, S the symbol table, I an import and E an export. A dot (●) marks names you gave. Functions without a name are called `sub_` and their address, with a hint such as a string they use.

Assembly and C are side by side. Select a line in one and the other shows what belongs to it. Click a name to highlight every use of it, and double-click to go there.

## Read a stripped program

Without names, start from what the program cannot hide:

1. Open Strings with Cmd 6 and look for a message you have seen the program print.
2. Press X to list the code that uses it, then Enter to go there.
3. Or open Imports with Cmd 7. Whatever calls `CreateFileW` or `recv` is a good place to look.
4. Rename what you understand with N. The new name shows up everywhere at once, so the next function is easier to read.

Mirage knows the prototypes of common C, POSIX and Windows functions, so their arguments have the right types. It also finds out which arguments a `printf` takes from its format string.

## Use debug information

DWARF and PDB files give you the original names of functions, variables, structures and enums. Mirage reads them when they are inside the program or next to it, such as `app.pdb` or `app.dSYM`. For a file somewhere else, choose **Load debug symbols** from Cmd K.

## Give things names and types

| Key | What it does |
| --- | --- |
| N | Rename a function, variable or global |
| Y | Set the type of a variable, or the signature of a function |
| ; | Comment on a line |
| Cmd D | Bookmark an address |
| Cmd Z | Undo |

With Vim keys on, press T instead of Y.

Types are written in C. Open Types with Cmd 0 and choose **Declare** to write one, or **Import header** to read a whole file:

```
struct Packet {
    uint16_t kind;
    uint16_t length;
    uint8_t  data[64];
};
```

Then select a variable, press Y and enter `struct Packet *`. Offsets such as `*(param_1 + 2)` turn into `packet->length`.

## See the shape of a function

Cmd 3 draws the function as a graph. Green lines are taken jumps, red lines are the way on when a condition is false. Scroll to move around. **Copy as text** gives you a drawing that fits in a comment or an issue.

Cmd 4 draws who calls whom, in both directions. Cmd 5 shows the bytes.

## Ask AI

Press A in a function to ask about it. Mirage uses the Codex, Claude Code or Antigravity command line tool that you have installed and signed in to. Choose one in the settings.

Only the C code of that function and your question are sent, and only when you press Enter. Answers never change your project on their own. Suggested names, types and comments wait under Proposals until you accept them.

Other AI tools can connect too, with the `mirage-mcp` server that comes with Mirage:

```
mirage-mcp --binary path/to/program
```

## Take your work with you

**Export all C code** with Cmd E writes one file with every type and function. For a single function, use **Copy C code**, **Copy assembly** or **Copy graph as text** from Cmd K.

## Make it yours

Cmd , opens the settings: light or dark, code size, instruction bytes and Vim keys. Press ? to see every shortcut.
