# tools

Static tooling that reads and transforms .NET assemblies on disk — no runtime required.

- [`hao-obf`](hao-obf) — obfuscate .NET assemblies: rename, control-flow, encryption (work in progress).
- [`hao-vm`](hao-vm) — sandboxed static IL interpreter: execute a method's IL to fold encrypted constants/strings (powers `hao-deob`).
- [`hao-deob`](hao-deob) — statically deobfuscate .NET assemblies: undo control-flow flattening and string/constant encryption (ConfuserEx, hao-obf, Agile.NET, Babel, …).
