# Getting started with Mirage

Mirage shows you what a compiled program does. It reads Windows, Linux and macOS programs, turns machine code back into C and lets you name and annotate what you find. A program only runs when you debug it.

## Open a program

Drop a file on the window, press Cmd O, or paste a path into the search field. No file at hand? Choose **Try the sample**.

To open programs from a terminal on a Mac, put Mirage in the Applications folder and link its command once:

```
sudo mkdir -p /usr/local/bin
sudo ln -s /Applications/Mirage.app/Contents/Resources/bin/mirage /usr/local/bin/mirage
```

Then `mirage path/to/program` opens it in a new window, and `mirage` alone opens the start page. On Windows, add the folder of `Mirage.exe` to your `Path` and use the same command.

Programs are not the only thing you can open:

- **Libraries:** `.dll`, `.so`, `.dylib`, and static libraries such as `.a` and `.lib`. Mirage links the parts of a static library, so you read it like one program.
- **Object files and kernel modules:** `.o`, `.obj` and `.ko`.
- **Apps and frameworks for macOS:** drop the whole bundle. If a file has code for several processors, **Read as another processor** in Cmd K switches between them.
- **Firmware and other raw bytes:** Mirage asks which processor they are for and where they are loaded, and remembers it.

Your names, types and comments are saved as you make them, in a `.mirage.sqlite` file next to the program. The program itself never changes. Everything you opened before is on the start page.

## Find your way

`main` or `WinMain` opens first when Mirage can find it. These three keys take you almost everywhere:

| Key | What it does |
| --- | --- |
| Cmd K | Search functions, strings, types and commands |
| Enter | Follow what is under the cursor |
| Esc | Go back |

On a Mac, every command is also in the menu bar at the top of the screen, with its key. The name of the open view, next to the file name, lists all views. On Windows and Linux, the views and the main commands are at the top of the window.

The list on the left holds every function. The letter in front tells where its name comes from: D is debug information, S the symbol table, I an import, E an export and L a library that Mirage recognized. A dot (●) marks names you gave. Functions without a name are called `sub_` and their address, with a hint such as a string they use.

Assembly and C are side by side. Select a line in one and the other shows what belongs to it. Click a name to highlight every use of it, and double-click to go there.

The strip above the code is the whole program. Code, library functions, data and text have their own shades, and the light line is where you are. Click anywhere to go there.

## Read a stripped program

Without names, start from what the program cannot hide:

1. Open Strings with Cmd 6 and look for a message you have seen the program print.
2. Press X to list the code that uses it, then Enter to go there.
3. Or open Imports with Cmd 7. Whatever calls `CreateFileW` or `recv` is a good place to look.
4. Rename what you understand with N. The new name shows up everywhere at once, so the next function is easier to read.

Mirage knows what the platforms offer, so calls have their real arguments, structures and constants even without debug information:

- **C and POSIX:** the common functions. Which arguments a `printf` takes comes from its format string.
- **Windows:** the Win32 API with its structures, flags, error codes and COM interfaces, such as `CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, …)`.
- **macOS:** the C functions, classes and methods of the common frameworks. Objective-C reads as `[array addObject:item]`. Calls that only count references are left out.
- **C++:** `std::string`, `std::vector`, `std::map`, smart pointers and more, in the layouts of Clang, GCC and Visual Studio.

## Search for many things at once

Press Cmd Shift F and type what to look for, one thing per line: names, text, numbers, or bytes with `??` for unknown ones, such as `48 8b ?? 05`. Shift Enter starts a line, Enter searches. **From a file** takes a list, such as function names or indicators from a report.

Choose where to look: names, strings, types, comments, bytes, assembly and C code. Reading the C code of a large program takes a moment. Results appear while it goes on.

The list on the left says how often each thing was found, and a click leaves only its results. Double-click a result to go there. **Export** saves them all as a table.

## Work with libraries

Imports lists what a program takes from which library. Press Cmd Enter on one to open that library at the function, if the file is on this computer.

Static libraries become part of the program, and a stripped program does not say which functions came from them. If you have the library, or any program with names that contains it, open it and choose **Recognize these functions in other programs** from Cmd K. From then on Mirage names the same functions wherever it finds them and marks them with L.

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

Then select a variable, press Y and enter `struct Packet *`. Offsets such as `*(param_1 + 2)` turn into `packet->length`. Types of Windows and macOS such as `WIN32_FIND_DATAW` or `NSArray *` are there without a header.

## See the shape of a function

Cmd 3 draws the function as a graph. Green lines are taken jumps, red lines are the way on when a condition is false. Scroll to move around. **Copy as text** gives you a drawing that fits in a comment or an issue.

Cmd 4 draws who calls whom, in both directions. Cmd 5 shows the bytes.

## Change bytes

To change what a program does, select an instruction and press E to write other bytes, or choose **Replace with NOPs** from Cmd K. The assembly and the C code follow at once. Changes are part of your project, so Cmd Z takes them back. **Save a patched copy** with Cmd Shift S writes a new file.

macOS and Windows may refuse a changed program that was signed. On macOS, sign it again with `codesign -f -s - file`.

## Debug a program

Set a breakpoint with B, or click left of an address, and press F5. Mirage starts the program and stops there. Only do this with programs you trust: it runs with your rights, not in a sandbox.

| Key | What it does |
| --- | --- |
| F5 | Run or continue |
| F10 | Step over |
| F11 | Step into |
| Shift F11 | Step out |
| F4 | Run to this place |
| F6 | Pause |
| Shift F5 | Stop |

The panel on the right has the call stack, registers, breakpoints, threads and what the program prints. Values that changed since the last stop stand out. Double-click a register to change it. Hex shows the live memory of the program while it is stopped.

Mirage can debug a program in three ways:

- **On this computer**, if the program is made for it. Windows needs nothing else. Linux needs `gdbserver`. macOS needs the Xcode command line tools and asks for your password the first time. Programs that Apple protects cannot be debugged.
- **Attach to a running copy** from Cmd K. The program goes on when you stop debugging.
- **Connect to a debug server** from Cmd K. This is the way to other computers, emulators and boards, for any processor.

Run one of these where the program is, then connect to port 1234:

```
gdbserver :1234 ./program
qemu-system-arm -M virt -kernel firmware.elf -S -s
qemu-aarch64 -g 1234 ./program
```

A debug server lets anyone who can reach it control the program. Keep it on your own network, or use an SSH tunnel.

## Ask AI

Press A in a function to talk about it. Mirage works with the command line tool of Codex, Claude or Antigravity, with the account you use there. Install one and sign in once in a terminal:

| Assistant | Sign in with |
| --- | --- |
| Codex | `codex login` |
| Claude | `claude auth login` |
| Antigravity | `agy login` |

The box where you type shows which model answers. Click it, or press Cmd Shift M, to choose another one and how long it may think. More thinking takes longer and uses more of your plan. A model that is not in the list works too: type its name.

The assistant looks around in the program by itself: it reads functions, follows calls, searches strings and bytes. You see every step, and a click takes you to the same place. What it reads is sent to the company behind it, so think twice before you ask about a program you may not share. Nothing is sent before your first question.

Answers never change your project on their own. Suggested names, types, comments and patches wait under Proposals until you accept them. The assistant cannot run commands, change files or debug.

Other AI tools can connect too, with the `mirage-mcp` server that comes with Mirage:

```
mirage-mcp --binary path/to/program
```

## Take your work with you

**Export all C code** with Cmd E writes one file with every type and function. For a single function, use **Copy C code**, **Copy assembly** or **Copy graph as text** from Cmd K.

## Make it yours

Cmd , opens the settings: light or dark, code size, instruction bytes and Vim keys. Press ? to see every shortcut.
