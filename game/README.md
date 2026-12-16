# game

Engine- and game-specific integration: read Unity Il2Cpp games, hook them from the inside, interop with Godot/.NET, and draw an in-game overlay.

- [`hao-il2cpp`](hao-il2cpp) — read Unity Il2Cpp games and generate assemblies for them (work in progress).
- [`hao-il2cpp-runtime`](hao-il2cpp-runtime) — hook and call into Il2Cpp games from inside the game, like MelonLoader.
- [`hao-il2cpp-unity`](hao-il2cpp-unity) — typed Unity wrappers (game objects, UI, scenes) for Il2Cpp mods, and example mods.
- [`hao-godot`](hao-godot) — typed Godot/.NET (CoreCLR) interop and texture extraction for game mods.
- [`hao-egui-overlay`](hao-egui-overlay) — engine-agnostic egui overlay via OpenGL/Vulkan swapchain hooks.
