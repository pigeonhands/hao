# game

Engine- and game-specific integration: read Unity Il2Cpp games, hook them from the inside, interop with Godot/.NET, and draw an in-game overlay.

- [`hao-il2cpp`](hao-il2cpp) — read Unity Il2Cpp games and generate assemblies for them (work in progress).
- [`hao-il2cpp-runtime`](hao-il2cpp-runtime) — hook and call into Il2Cpp games from inside the game.
- [`hao-il2cpp-unity`](hao-il2cpp-unity) — typed Unity wrappers (game objects, UI, scenes) for Il2Cpp mods, and example mods.
- [`hao-godot`](hao-godot) — typed Godot/.NET (CoreCLR) interop and texture extraction for game mods.
- [`hao-mono-unity`](hao-mono-unity) — typed Mono/Unity wrappers (transforms, components, textures) for native mods.

The engine-agnostic overlay (OpenGL, Vulkan and Direct3D 11 present hooks) is its own crate, [`runga`](https://crates.io/crates/runga).
