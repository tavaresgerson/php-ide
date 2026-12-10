# Release checklist

Run this before tagging any `v*` release (step 30.2 of the stabilization),
on the **nightly build** of the commit you are about to tag, installed the
way users install it (`.deb` or AppImage from the nightly pre-release). It
takes about 20 minutes. A release is tagged only when every box is ticked
and the CI of the commit is green.

Use a real project you work on — a Laravel application is the reference —
not a fixture. Write down anything odd as an issue, even if it is small.

## Before

- [ ] The CI of the commit is green on `master` (lint, test, database,
      package, flatpak).
- [ ] `phpide --version` prints the last tag plus the commits since it and
      the commit you are about to tag (`1.2.3+gitN.gabcdef`: `gabcdef` is
      that commit). The tag itself sets the release's version.
- [ ] No open issue labelled `data-loss` or `crash` that this release
      should fix.

## Editing and PHP

- [ ] Open the project from the Welcome screen; the tree, the index
      ("Indexing…" ends) and the PHP language server (status bar) come up.
- [ ] Type in a controller: completion after `$this->` and `::`, parameter
      info (Ctrl+P), quick documentation (Ctrl+Q).
- [ ] Go to definition (Ctrl+B) into the project and into `vendor/`; back
      with Ctrl+Alt+Left.
- [ ] Rename a method (Shift+F6) used in two files; undo it.
- [ ] Reformat a file (Ctrl+Alt+L); Alt+Enter on a warning offers a fix.
- [ ] Save `artisan` after an edit and check it is still executable
      (`ls -l artisan`).
- [ ] Open a file saved in ISO-8859-1 (`printf "<?php echo 'Ol\xe1';\n" >
      latin1.php`): the accent shows, the status bar says windows-1252;
      add a line with "ç", save, and `file latin1.php` still says
      ISO-8859.

## Run, test and debug

- [ ] Run a PHPUnit test from the gutter; the test tree shows the result.
- [ ] Debug the same test with a breakpoint (Xdebug): it stops, Variables
      shows the locals, Step Over (F8) and Resume (F9) work.
- [ ] The Terminal tab opens a shell in the project folder.

## Git

- [ ] Change a file: the gutter marks the lines and the Commit tool window
      lists it.
- [ ] Commit with a message (keyboard only: Ctrl+K, type, Ctrl+Enter);
      the log shows it. Undo the commit with Git if you do not want it.

## Data and HTTP

- [ ] Connect to the project's database (`.env` detected), open a table,
      run a query in a console.
- [ ] Open the project's model (or create one from the schema), move a
      table, save; the `.dbml` changes only where it should.
- [ ] Run a request of an HTTP collection, if the project has one.

## Crash and recovery

- [ ] Type in a file without saving, then kill the IDE
      (`pkill -9 phpide`). Start it again: the project offers the unsaved
      text back, and Recover restores it.
- [ ] Close with unsaved changes: the IDE asks (Save / Don't Save /
      Cancel).
- [ ] Help › Report a Problem… opens the dialog with the right version and
      system; Cancel closes it.

## After

- [ ] Tag with an annotated tag whose message is the release title and
      notes, in English: `git tag -a v1.2.3`, then
      `git push origin v1.2.3`.
- [ ] The release job publishes the `.deb`, the AppImage, the Flatpak and
      `SHA256SUMS`; download one and check its checksum.
