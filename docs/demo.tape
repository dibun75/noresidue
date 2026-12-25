# Records docs/demo.gif and docs/demo.mp4, about 16 seconds.
#
#     brew install vhs        # tested with 2.0.1
#     vhs docs/demo.tape      # from the workspace root
#
# The hidden part builds hvsnap and signs it, which Hypervisor.framework needs.

Output docs/demo.gif
Output docs/demo.mp4

Require cargo

Set Shell "bash"
Set FontSize 18
Set Width 1200
Set Height 760
Set Padding 20
Set Framerate 30
Set TypingSpeed 45ms

Hide
Type "cargo build -q --release -p hvsnap-cli && sh scripts/hv-runner.sh target/release/hvsnap --version && export PATH=$PWD/target/release:$PATH && clear"
Enter
# The prompt is back once the build is done.
Wait@120s />$/
Sleep 500ms
Show

Type "hvsnap --help"
Sleep 300ms
Enter
Sleep 3s

Type "hvsnap fuzz --iters 150000 --tui"
Sleep 300ms
Enter
# About 4 seconds of fuzzing. The dashboard stays open when it is done.
Wait+Screen@60s /hvsnap: done/
Sleep 2s
Type "q"
Sleep 3s
