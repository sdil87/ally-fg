<h1 align="center"><img src="assets/icon.png" width="48" align="absmiddle" alt=""> &nbsp;Ally FrameGen</h1>

<p align="center">
  <strong>More FPS. Same power budget.</strong><br>
  NPU-powered frame generation for the ROG Xbox Ally X and other Windows 11 handhelds with AMD XDNA 2.
</p>

<p align="center">
  <a href="assets/menu-fh6.png"><img src="assets/ally-x.png" width="620" alt="ROG Xbox Ally X running Forza Horizon 6 with the Ally FrameGen overlay. View the menu up close."></a>
</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a> &nbsp;·&nbsp;
  <a href="#uninstall">Uninstall</a> &nbsp;·&nbsp;
  <a href="#controls">Controls</a> &nbsp;·&nbsp;
  <a href="#which-mode-should-i-use">Modes</a> &nbsp;·&nbsp;
  <a href="#performance-at-13-w">Benchmarks</a> &nbsp;·&nbsp;
  <a href="#common-questions">FAQ</a>
</p>

- **More GPU headroom for your game.** The NPU handles AI motion estimation to keep GPU overhead low.
- **No DLL swaps or injection.** Ally FrameGen runs as a separate overlay and leaves your game files untouched.
- **Designed for responsive controls.** A short render queue helps limit the delay between input and what you see.

## What you need

- **Windows 11** and an **AMD XDNA 2 NPU**. Tested on the ROG Xbox Ally X with the Ryzen AI Z2 Extreme.
- The AMD NPU driver and the Windows ML AMD NPU Execution Provider.
- A game in **Borderless Windowed** or **Windowed** mode.

## Install

Ally FrameGen is portable. No installer is needed.

1. Download the Windows x64 package from [Releases](https://github.com/sdil87/ally-fg/releases). If the app and runtime ZIP are listed separately, download both from the same release.
2. Extract the ZIP into its own folder, such as `Documents\Ally FrameGen`. Make sure `ally_fg.exe` is next to `onnxruntime.dll` and the `.onnx` files.
3. Open your game. Double-click `ally_fg.exe`, then switch back to the game.

**Frame generation is already on.** Look for the FPS counter in the top-left corner.

In a game, try a slow camera turn. At **40 captured FPS**, the default **2X** mode aims for **80 FPS** on screen. Press **Alt + Page Up** to turn frame generation off, then again to compare.

## Capture one game window (experimental)

Quit any running copy with **Ctrl + Alt + Q**. Run **Start-Window-2X.cmd** next to the executable, or use `ally_fg.exe --capture window --mode 0`. Launching the EXE without a capture option keeps the original desktop mode.

1. Focus an SDR game in windowed or borderless mode. Press **Ctrl + Alt + W** to select it. You can also choose **Select foreground window in 3s** from the tray and switch to your game.
2. Move the game across your displays. The overlay follows the client area, including across monitor boundaries. Your chosen FPS mode stays the same. Displays with different refresh rates may show different numbers of frames.
3. Switch away or minimize to pause. Return to resume. **Alt + Page Up** toggles frame generation without clearing the target.
4. Press **Ctrl + Alt + W** on the same window to clear it, or on another window to switch. Closing the target clears the selection. The tray also offers **Clear window selection**.

Check the tray tooltip and `ally-window.log` when using the launcher. Capture can pause if another window covers the game. Protected content, exclusive fullscreen and HDR are outside the supported scope. Window capture never falls back to the desktop. Mixed-GPU setups need further testing.

The launcher respects `ALLY_FG_VITIS_EP` if you already use a standalone AMD provider. Set it to the full path of `onnxruntime_vitisai_ep.dll` in your current environment. Keep the other native libraries alongside that DLL.

## Uninstall

1. If you enabled **BOOT**, turn it off in the app menu. You can also right-click the tray icon and uncheck **Start at Windows Boot**.
2. Right-click the tray icon and choose **Quit Ally FrameGen**, or press **Ctrl + Alt + Q**.
3. To keep your settings, copy `ally_fg.cfg` and `ally_fg_profiles.ini` somewhere else.
4. Delete the folder you created during installation.

## Controls

![Hold View and press Menu to open settings. Hold View and click the right stick to toggle frame generation. Keyboard shortcuts are Alt + Page Down and Alt + Page Up.](assets/controller-shortcuts.svg)

**View** is the button with two overlapping rectangles, sometimes called **Select** or **Back**. **Menu** has three horizontal lines. Hold View and tap Menu to open settings.

| D-pad ↑ ↓ | D-pad ← → or A | B |
|:---:|:---:|:---:|
| Select a row | Change the setting | Close the menu |

<details>
<summary><strong>All shortcuts and tray controls</strong></summary>

| Action | Controller | Keyboard |
|---|---|---|
| Turn frame generation on or off | View + press the right stick | Alt + Page Up |
| Open or close the menu | View + Menu | Alt + Page Down |
| Switch to 2X or 3X | View + D-pad Down or Up | Ctrl + Alt + 2 or 3 |
| Compare both views side by side | Choose **SPLIT** in the menu | Ctrl + Alt + C |
| Quit the app | — | Ctrl + Alt + Q |

Right-click the icon in the Windows system tray to check the installed version, toggle frame generation, open the menu, open GitHub Releases to check for updates, or quit.

</details>

**ROG Ally tip** — In Armoury Crate SE, map the rear buttons **M1** and **M2** to **Alt + Page Up** and **Alt + Page Down**. That gives you one button for frame generation and one for the menu.

## FPS and frame times

<p align="center">
  <img src="assets/fps-fh6.png" width="588" alt="Example overlay showing 40 captured FPS, 80 output FPS and a green frame-time graph with a yellow bump and a red spike.">
</p>

| In this example | What it means |
|---|---|
| **40** in white | The app captures 40 frames per second. |
| **80** in green | The app outputs 80 frames per second, including generated frames. |
| **Graph** | Each bar shows the time between output frames. A taller bar means a longer wait. Green is near or below the target, yellow is slower, and red marks a spike. |

You can hide the counter and graph separately with **FPS** and **GRAPH** in the menu.

## Which mode should I use?

Start with **MODE** set to **2X**. For games, aim for at least **30 captured FPS**. Extra frames can make camera movement look smoother, but the game still processes input at its own pace.

| Mode | What it does |
|---|---|
| **2X · 3X · 4X** | Targets a multiple of the captured frame rate, up to 120 FPS. |
| **A60 · A72 · A90 · A120** | Targets a specific output rate. For example, A90 aims for 90 FPS as the game’s frame rate changes. |

The app remembers your mode, FPS counter and graph preferences for each game.

## Try it on YouTube

Ally FrameGen also works with YouTube in your browser. Try a video with a slow camera pan, like a drone shot over a city. Let the player controls fade away, then press **Alt + Page Up** to compare how smoothly the buildings move across the screen. No browser extension needed.

Start with **2X**. If the white counter reads **30**, the app aims for **60 FPS** on screen. Playback speed stays the same.

The white counter tracks screen updates, so it can differ from the video's own frame rate. A moving cursor or an animated page can change the reading.

## Performance at 13 W

On the **ROG Xbox Ally X** in 13 W Silent mode, Ally FrameGen 2X raised the displayed frame rate in *Death Stranding Director’s Cut* from **42.1 to 74.9 FPS at 1080p** and from **51.3 to 89.4 FPS at 900p**.

Across both resolutions, the game’s own frame rate dropped by an estimated **11–13%** with Ally FrameGen, **23–25%** with OptiScaler and **about 31%** with Lossless Scaling. We estimated the game’s frame rate by dividing the 2X output by two.

<p align="center">
  <a href="assets/visuals/01_benchmark_13w.png#gh-light-mode-only"><img src="assets/visuals/01_benchmark_13w.png" width="840" alt="2X output at 1080p and 900p, respectively. Ally FrameGen reached 74.9 and 89.4 FPS, OptiScaler reached 63.3 and 79.5 FPS, and Lossless Scaling reached 58.2 and 71.2 FPS."></a>
  <a href="assets/visuals/01_benchmark_13w-dark.png#gh-dark-mode-only"><img src="assets/visuals/01_benchmark_13w-dark.png" width="840" alt="2X output at 1080p and 900p, respectively. Ally FrameGen reached 74.9 and 89.4 FPS, OptiScaler reached 63.3 and 79.5 FPS, and Lossless Scaling reached 58.2 and 71.2 FPS."></a>
</p>

<sub>Ally FrameGen v0.4.3-rc.1 · FSR 3.1 Quality · 120 Hz VRR · 15-second PresentMon runs with the same camera rotation and save.</sub>

## How it works

When the GPU handles both the game and frame generation, it has less time to render each game frame. That matters most when you’re playing at low power.

Ally FrameGen uses the **AMD XDNA 2 NPU** to track how objects move between frames while the GPU keeps rendering the game. The GPU then uses that motion data to draw extra frames. It also checks for fine details that stay in place, like a crosshair, to help keep them steady.

<p align="center">
  <a href="assets/visuals/02_npu_offload_flow.png#gh-light-mode-only"><img src="assets/visuals/02_npu_offload_flow.png" width="840" alt="The GPU captures game frames and sends them to the NPU for motion estimation. The GPU uses that motion data to draw intermediate frames."></a>
  <a href="assets/visuals/02_npu_offload_flow-dark.png#gh-dark-mode-only"><img src="assets/visuals/02_npu_offload_flow-dark.png" width="840" alt="The GPU captures game frames and sends them to the NPU for motion estimation. The GPU uses that motion data to draw intermediate frames."></a>
</p>

## Common questions

**The FPS counter is high, but the controls feel slow. What helps?**

Check the first number on the counter. If it’s below 30, try lowering the game’s graphics settings or render resolution. Fast turns can also show visual artifacts when the game’s frame rate is low.

**I opened the app, but there’s no window.**

The app runs in the system tray. Look under the hidden icons near the Windows clock. If you see the icon but no overlay, check that the game is in windowed or borderless mode and that **FG** and **FPS** are on in the menu.

**The app reports an NPU startup error.**

Check that the runtime ZIP is extracted and the files below are in the same folder. If they’re present, check your AMD NPU driver and the Windows ML provider (`Microsoft.WinML.AMD.NPU.EP.Framework`).

```text
ally_fg.exe
onnxruntime.dll
v4_enc_ctx.onnx
v4_coarse_ctx.onnx
v4_ref4_ctx.onnx
```

**Can I use it in multiplayer games?**

Ally FrameGen captures the screen and draws an overlay without injecting code into the game. Check your game’s rules for third-party overlays before using it online.

**How do I start Ally FrameGen with Windows?**

Enable **BOOT** in the menu. The app starts in the tray with frame generation off.

**How do I update without losing my settings?**

Quit the app and replace the app and runtime files together. Keep `ally_fg.cfg` and `ally_fg_profiles.ini` in the same folder.

<details>
<summary><strong>Build from source</strong></summary>

On Windows, run the following command from the project folder with Rust and the MSVC build tools installed.

```powershell
cargo build --release --locked
```

Copy `target\release\ally_fg.exe` into the extracted runtime folder. The runtime files are distributed separately from the source code.

To start in the tray with frame generation off, run this from the runtime folder.

```powershell
.\ally_fg.exe --start-hidden
```

</details>

## License

[MIT](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

<sub>Preview images from <a href="https://rog.asus.com/us/gaming-handhelds/rog-ally/rog-xbox-ally-x-2025/gallery/">ASUS</a> and <a href="https://store.steampowered.com/app/2483190/Forza_Horizon_6/">Forza Horizon 6</a>. Overlay values are illustrative.</sub>
