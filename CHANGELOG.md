# Changelog

## 0.1.38
- New: Hardware tab in Settings to pick GPU, CPU or separate decoding, SVP, RIFE and encoding
- Changed: Single GPU by default for SVP, RIFE and NVENC, with opt-in multi-GPU
- Changed: Over 50% smaller downloads on Windows and Linux
- Fixed: Multi-GPU crashes, stalls and GPU/iGPU slowdown

## 0.1.37
- New: Lossless cut joins clips into one file
- New: 10-bit and 16-bit input for SVP, RIFE, masking and blending
- New: Multi-GPU support for SVP, RIFE and NVENC
- New: TensorRT 11.5 support
- Changed: One SVP fast mode for all presets
- Fixed: Missing dock icon on Wayland
- Fixed: Lossless cut of some HEVC files
- Fixed: Extra frames at the end of a lossless cut

## 0.1.36
- Faster: MKV audio seeking
- Fixed: Preview audio sync
- Fixed: Cached preview CPU spikes
- Fixed: Memory and autosave settings resetting
- Fixed: Windows parking work on E-cores

## 0.1.35
- New: Fast mode for SVP
- Faster: Everything, you need to move faster than that amigo, speed is life
- Fixed: Delayed release notes in the update window

## 0.1.34
- Faster: RIFE with peel mask
- Fixed: Preview freeze on mask changes
- Fixed: Maximized window at startup

## 0.1.33
- New: Preview cache, marked on the timeline
- New: Last crash in debug info
- Changed: Playback skips frames instead of buffering
- Changed: Grouped Settings window
- Changed: Lower render memory use
- Faster: Moving the playhead while paused
- Faster: Blending
- Fixed: Stutter at playback start
- Fixed: Full resolution playback
- Fixed: Wrong fps counter
- Fixed: Mask editor cancel
- Fixed: Ctrl drag of selected clips
- Fixed: Raw video streams
- Fixed: Lossless cuts of some files
- Fixed: Low encode quality on Mac
- Fixed: Rare crashes
- Fixed: Hang on close

## 0.1.32
- Fixed: Image masks did not render

## 0.1.31
- New: Secret quality options
- New: AV1 decoding on the GPU
- New: Audio track names
- New: Copy the rendered file
- New: Draggable timeline scroll bar
- New: Image masks
- New: Mask editor
- Faster: GPU decoding
- Faster: Masking
- Fixed: Crash on odd sizes
- Fixed: Stuck delete confirm
- Fixed: Undo for all clips
- Changed: Finer waveforms
- Changed: Aligned settings panel
- Changed: aetopia theme

## 0.1.30
- Faster: TensorRT
- Faster: RIFE on Vulkan
- Faster: TensorRT setup
- Fixed: Blurry TensorRT output
- Changed: One model list
- Changed: Accented main buttons

## 0.1.29
- Fixed: Peel artifacts
- Fixed: SVP falling back to the CPU with RIFE on
- Fixed: Blending failing when VRAM runs out
- Changed: SVP returns to the GPU when VRAM frees up

## 0.1.28
- New: Auto fit timeline
- New: Ripple delete by default
- Changed: Timeline fits exactly

## 0.1.27
- New: Clip speed
- New: Box and range selection
- New: Ripple delete
- New: Corner fades
- New: Snapping toggle
- New: Track menu
- New: Keyboard control
- New: Screen reader support
- Changed: Clips stop at clips
- Changed: Steady timeline and playhead
- Changed: New transport layout
- Changed: Cleaner project settings
- Fixed: System smooth scroll
- Fixed: Black preview line

## 0.1.26
- New: Preview buffering
- Faster: High fps previews
- Faster: Timeline loading
- Changed: Smoother preview audio

## 0.1.25
- Fixed: TensorRT crashing on Windows, it worked on my machine (my machine runs linux)
- Fixed: Crash on clips that change size midway
- Changed: Clearer mask notes

## 0.1.24
- Fixed: GUI going poof when turning on blending, the CLI is no longer the favorite child

## 0.1.23
- Faster: SVP on medium, up to 2x, also on 4:4:4
- Faster: GPU decoding, also for blend only
- New: Default preview zoom
- New: Effort tooltips with the encoder preset, like NVENC p1
- New: Maximized state kept between sessions
- New: Warnings for damaged video and cropped odd sizes
- Changed: Clearer error messages
- Fixed: Audio cut off at the end
- Fixed: RIFE crashes on Vulkan
- Fixed: TensorRT not starting on Windows
- Fixed: Renders differing slightly between runs
- Fixed: Renders failing when VRAM runs out
- Fixed: Rotation metadata ignored
- Fixed: Preview lag during renders
- Fixed: CLI ignoring a second Ctrl-C
- Fixed: CLI joining audio files with clips

## 0.1.22
- Changed: Project settings are available without project files
- Changed: Cleaner project settings window
- Fixed: Project menu items that did nothing
- Fixed: Release notes cut off in the update window
- Fixed: Update window ignored the smooth scroll setting

## 0.1.21
- New: Project files to save and reopen your timeline
- New: Canvas size, frame rate and background for each project
- New: Settings window
- New: Share configs with a short code
- New: Replace a clip on the timeline
- New: Lower preview resolution for smoother playback
- New: Turn off the preview
- Faster: RIFE v4.25 and newer models
- Faster: Preview when moving the playhead or changing settings
- Faster: Timeline with many clips
- Changed: Pre-interpolation is only available with SVP
- Changed: Model list links to more RIFE models
- Fixed: High VRAM use with SVP
- Fixed: Audio too loud in clips with several audio tracks
- Fixed: Crash when TensorRT fails
- Fixed: Broken TensorRT after an interrupted install
- Fixed: Playback could start during a render

## 0.1.20
- Fixed: Crash on Windows when moving the playhead or changing settings
- Faster: Preview when moving the playhead between clips
- Faster: Less memory and fewer threads in the preview and renders
- Faster: RIFE starts sooner on the next clip

## 0.1.19
- Fixed: Freeze with the peel mask on high frame rate video
- Fixed: Crash when TensorRT is selected on a fresh install

## 0.1.18
- New: 4:4:4 support, full color detail from input to output
- Faster: RIFE on Vulkan, about twice as fast
- Faster: RIFE on TensorRT
- Changed: TensorRT builds once per model, not for each video size
- Fixed: TensorRT progress stuck at 67%
- Fixed: Less precise RIFE motion on Vulkan in wide videos
- Fixed: Crash on exit after RIFE on Vulkan
- Fixed: Rare crash with the peel mask
- Fixed: Wrong colors from RGB sources

## 0.1.17
- Fixed: Slow dedup on CPUs with many threads
- Fixed: Zoom label cut off

## 0.1.16
- New: Dedup is set by the share of repeats it replaces
- New: "interpolini GUI" entry in Send to
- New: Release notes in the update window
- New: Encode effort on VAAPI
- New: TensorRT errors in the log
- Faster: Dedup without interpolation
- Faster: RIFE on AMD
- Changed: Save frame is in the playback bar and the preview menu
- Fixed: Crash when switching settings fast
- Fixed: Size estimate counted empty space
- Fixed: Black at the start of the file
- Fixed: Frozen frame in separate files
- Fixed: Audio cut short at the end
- Fixed: Restart note after switching FFmpeg back
- Fixed: TensorRT engine on Windows

## 0.1.15
- New: Save the preview frame
- New: Show saved files in their folder
- New: Split with Ctrl+K and Ctrl+B
- Fixed: Peel specks and blocks in motion

## 0.1.14
- New: Fastest encode effort
- New: Peel masking for RIFE
- New: Sections stay open or closed
- New: Render log in debug info
- Faster: Encoding on cards with two NVENC chips
- Fixed: Blend graph without a selected clip
- Fixed: Lost GPU with two RIFE passes

## 0.1.13
- New: Lossless cut as its own mode
- New: Threads and GPU in debug info

## 0.1.12
- New: Size target with a size estimate
- New: Windows installer
- Faster: Blending

## 0.1.11
- New: Render time after a render
- Changed: Film tuning and dedup are on by default
- Faster: Dedup with SVP
- Fixed: Still mask after RIFE pre-interpolation
- Fixed: Peel on solid overlays

## 0.1.10
- New: Masking with peel or still

## 0.1.9
- Faster: SVP motion search

## 0.1.8
- New: Gain, fades, crossfades and roll trim
- New: Moving a clip trims the clip under it
- New: Preview volume
- New: Blend gamma
- New: Tips during a render
- New: Backspace removes a clip
- Faster: Preview plays through cuts
- Fixed: Sounds cut with their video
- Fixed: Lag when adding many clips
- Fixed: Clips opened after a stopped render

## 0.1.7
- New: VAAPI and Vulkan encoders
- Fixed: AV1 quality

## 0.1.6
- Faster: Preview

## 0.1.5
- Faster: RIFE, opening clips and 4:4:4 clips
- Fixed: SVP memory use

## 0.1.4
- New: Updates from inside the app
- New: Compare the original and the result
- New: Upscaler
- New: TensorRT status and requirements
- New: Shortcut tips

## 0.1.3
- New: File dialog, spinner and colors in the CLI
- New: Close all clips
- Fixed: Cancel and save a new config

## 0.1.2
- New: One audio track by default
- Fixed: Preview of clips with an odd width

## 0.1.1
- First release
