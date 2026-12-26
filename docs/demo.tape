# Records docs/demo.gif and docs/demo.mp4, about 25 seconds.
#
#     brew install vhs        # tested with 2.0.1
#     vhs docs/demo.tape      # from the workspace root
#
# The hidden part builds noresidue and signs it, which Hypervisor.framework needs.

Output docs/demo.gif
Output docs/demo.mp4

Require cargo

Set Shell "bash"
Set FontSize 16
Set Theme { "background": "#121614", "foreground": "#dfe5e1", "black": "#29302c", "red": "#ff8a80", "green": "#58c48d", "yellow": "#e0a04a", "blue": "#7fb2e5", "magenta": "#c79be0", "cyan": "#58c48d", "white": "#dfe5e1", "brightBlack": "#5f6b65", "brightRed": "#ff8a80", "brightGreen": "#58c48d", "brightYellow": "#e0a04a", "brightBlue": "#7fb2e5", "brightMagenta": "#c79be0", "brightCyan": "#58c48d", "brightWhite": "#ffffff", "cursor": "#dfe5e1", "selection": "#29302c" }
Set Width 1200
Set Height 800
Set Padding 20
Set Framerate 30
Set TypingSpeed 45ms

Hide
Type "cargo build -q --release -p noresidue-cli && sh scripts/hv-runner.sh target/release/noresidue --version && sh targets/build.sh --asan targets/stb_image >/dev/null && export PATH=$PWD/target/release:$PATH && cd targets/stb_image && clear"
Enter
# The prompt is back once the build is done.
Wait@120s />$/
Sleep 500ms
Show

Type "noresidue fuzz --target target-asan.elf --corpus seeds --iters 600000 --jobs 0 --tui"
Sleep 500ms
Enter
# The dashboard stays open when it is done.
Wait+Screen@90s /noresidue: done/
Sleep 3s
Type "q"
Sleep 5s
