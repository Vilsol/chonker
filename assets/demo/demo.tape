Output frames/

Set Shell bash
Set FontFamily "JetBrains Mono, JetBrainsMono Nerd Font Mono"
Set FontSize 20
Set Width 1680
Set Height 1000
Set Padding 20
Set Framerate 25
Set TypingSpeed 110ms
Set Theme { "background": "#16161e", "foreground": "#c8d0f0", "cursor": "#c8d0f0" }

Hide
Type "exec $DEMO_SCRIPTS/sandbox.sh"
Enter
Wait+Screen /❯/
Show

# The main screen.
Sleep 700ms
Type "chonker"
Sleep 500ms
Enter
Sleep 3s
Screenshot screenshot.png

# Through the folders, treemap following along.
Down
Sleep 1s
Down
Sleep 1s
Down
Sleep 1300ms
Right
Sleep 1500ms
Right
Sleep 1800ms
Left
Sleep 500ms
Left
Sleep 700ms
Up
Sleep 200ms
Up
Sleep 200ms
Up
Sleep 1s

# Biggest files, then types.
Type "2"
Sleep 2600ms
Type "3"
Sleep 2800ms

# What grew since yesterday; mark the build output.
Type "5"
Sleep 2800ms
Down
Sleep 700ms
Space
Sleep 700ms
Space
Sleep 1200ms

# Duplicates; mark the extra copies of one.
Type "6"
Sleep 1500ms
Enter
Sleep 2400ms
Space
Sleep 1300ms

# Review, trash, and back to a lighter home.
Type "d"
Sleep 3500ms
Type "m"
Sleep 2300ms
Type "1"
Sleep 3500ms
