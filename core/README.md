# core

The foundation: the .NET assembly library and the proc-macros it is built on.

- [`hao`](hao) — read, edit, create and write .NET assemblies (like dnlib / Mono.Cecil).
- [`hao-macros`](hao-macros) — the IL-authoring proc macros (`managed_body!`, `dotnet_class!`, `callchain!`, `#[derive(DotnetObject)]`) used by `hao`.
