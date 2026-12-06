# Windows test checklist

For whoever tests RedLauncher on Windows. It takes about 20 minutes plus the first download. You need a Microsoft account that owns Minecraft Java Edition. Nothing else needs to be installed: the launcher brings its own Java.

Send back, for every step: **pass or fail**, and a screenshot of the launcher window if anything looks wrong or a step fails (the log pane at the bottom has the details).

## 1. Install the old version first (this sets up the update in step 4)

1. Download `RedLauncher_0.1.1_x64-setup.exe` from <https://github.com/Redllamaaa/RedRustLauncher/releases/tag/v0.1.1>.
2. Run it. Windows may say "Windows protected your PC" because the installer isn't signed: click **More info**, then **Run anyway**.
3. Open RedLauncher from the Start menu.

## 2. Sign in and play (clean install)

1. Press **Sign in with Microsoft**. A code and a Microsoft page open in your browser: enter the code and sign in.
2. Press **Play**. The first launch downloads everything (a few minutes).
3. Pass if Minecraft opens and reaches the server connection screen with the mods loaded (you can see the mod list or the Fabric logo).

## 3. Second launch is fast

Close Minecraft, press **Play** again. Pass if the game window appears within a few seconds and the launcher downloads nothing.

## 4. Update (do this before the offline test)

1. Close and reopen RedLauncher with the network on.
2. Pass if it shows "RedLauncher 0.1.3 is available" (or newer) with an **Update and restart** button.
3. Press the button. Pass if the launcher restarts as the new version and **Play** still works.

## 5. Offline (on the updated version)

1. Close Minecraft. Turn off Wi-Fi / unplug the network cable.
2. Press **Play**.
3. Pass if the game still starts, and the launcher shows a notice that it is offline and playing as your saved profile (joining the server won't work offline, that is expected).
4. Turn the network back on.

## 6. A broken install repairs itself

Press **Verify files**. Pass if it finishes with "All files verified".

## Where things live

Game files and settings are in `%APPDATA%\RedLauncher`. Deleting that folder resets the launcher to a clean install.
