# Projection engine

Supports PRJ-01 through PRJ-04. Keep display lifecycle, visual masking and transport as independent state. A prepared item contains immutable ordered frames or a video reference and optional accompaniment.

| Intent | Expected behavior |
| --- | --- |
| Preview | Changes the operator selection only. |
| Take | Requires ready content and every selected display confirmed. Replaces the live item at the requested frame on every audience display and starts one audible transport. |
| Next / Previous | Clamp at first and last frame. Update the current frame even while masked. Audio identity and playback position remain stable. |
| Black / Restore | Toggle a black overlay while retaining the current frame. Audio continues and video transport retains its timeline. |
| Clear | Remove live frame, stop transport, and show a neutral black canvas. Restore after Clear has no effect. |
| Display lost / window closed | Suspend the extended output together, retire all windows in its generation and alert the operator. Accompaniment remains under explicit operator control. Projector video stops. |
| Recover | Re-enumerate, confirm the intended targets, then open in black. Require a new Take. For the same suspended item with surviving accompaniment, preserve that transport unless the operator explicitly restarts it. |

Keep one live item and revision stream for all selected extended displays, with one fullscreen window per target. Each window independently acknowledges placement, video preparation and rendered revisions. Keep every window black until the entire selection is verified and the operator presses Take. Keep the previous item live if any window fails to prepare the next video. Only the first selected target in display-list order plays video sound. When switching away from video, wait for every window to acknowledge the cut before releasing operator audio.

Scope each acknowledgment to its window and generation. On topology change close the extended output together. An OS may relocate a window before the app observes a disconnect, so check that exposure window on physical hardware. Store preferred targets when every display is uniquely identifiable and require confirmation on every launch. Keep clear and black visibly distinct in the operator UI.

For a two-projector rehearsal, verify both displays open black while the operator keeps the private preview. Take a deck and check navigation, Black, Restore and Clear on both projectors. Take a video and check playback on both and sound from one player. Disconnect either display while live, then confirm the available display or displays and verify recovery starts black and requires a fresh Take. Each video player starts when its window receives the live revision, so playback timing can vary by display.

| Platform | Phase 0 probe and fallback |
| --- | --- |
| Windows | Compare fullscreen with borderless bounds on mixed-DPI displays and negative coordinates. Validate hot-plug, target changes and WebView2 composition. |
| macOS | Compare native fullscreen Spaces with Tauri simple fullscreen on a supported version and a borderless window. Check separate Spaces settings, focus return, Dock/menu-bar behavior and reconnection. |
| Linux X11 | Validate placement and fullscreen under the selected window manager. Record desktop and scale. |
| Linux Wayland | Treat placement and fullscreen as compositor-mediated. Compare supported fullscreen requests and manual placement before fullscreen. If targeting is unreliable, certify only the modes that pass and document session-specific limitations. |
| Mirror / single display | The OS shares the desktop view. Warn the operator and use content-only fullscreen with local keyboard controls and a deliberate exit. Avoid assuming mirror detection is portable. |

Render against the actual projector viewport with aspect-preserving fit and letterboxing. Keep black/clear controls keyboard reachable in both operator and mirrored modes and suppress normal slide shortcuts inside text editing controls. [Tauri window API](https://docs.rs/tauri/latest/tauri/window/struct.Window.html) · [Tauri window backend platform notes](https://docs.rs/tauri-winit/latest/winit/window/struct.Window.html)
