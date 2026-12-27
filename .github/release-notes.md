## Before you update from 0.0.12

- **There is no way back to 0.0.12.** 0.0.13 updates the app database, and 0.0.12 cannot open it afterwards. To keep the option, quit Shodh and copy its data folder first (`%APPDATA%\com.shodh.rag-app` on Windows, `~/Library/Application Support/com.shodh.rag-app` on macOS).
- **Update the phone too.** The phone and the computer must run the same version. Until both run 0.0.13, the phone shows "Update needed" and keeps its pairing.

## Changed behaviour

- **Local-only mode** also refuses Ollama's cloud models (`-cloud`, `:cloud`). They were taken for models on this computer.
- **Personality** is on at **Light**. Shodh finds your first name and city by itself, keeps only the city's name, never your position, and puts neither in a cloud model's prompt unless you typed it. Turn it off in **Settings → General → Personality**.
- **Dictation** happens on your computer, also in Local-only mode. It no longer uses the system web view's speech recognition, which could send the sound to its maker, and needs a 646 MB download, offered when you first press the microphone. Not on Linux yet.
- **Notices** can show up to 3 desktop notifications a day. Each kind has its own switch in Settings.

## What's new in 0.0.13

- **A Shodh that speaks up.** A daily review of your tasks, a morning brief, notes before meetings, and a word when two things clash. The start screen shows what needs you today (#248).
- **Shodh beside you.** When something needs you, a small elephant walks to it and says so in a bubble you can answer in. **Ctrl+J** calls it to the mouse. In **Settings → Notices** it can just appear, or wait for you.
- **Talk to Shodh.** Press the microphone, or hold **Space** outside Ask, and say it. Your words appear and are sent after a moment; Esc stops them. With the voice installed, the answer is read aloud. Spoken words never approve anything.
- **Suggested automations.** Shodh notices a question you keep asking and offers to automate it. Nothing runs until you say yes (#248). Suggested tasks and decisions appear under an answer (#236).
- **Email.** Gmail with an app password, or another provider over IMAP. Shodh searches, reads and drafts; every message waits for your click, shown in full (#248).
- **Calendar and Zotero**, read-only. Calendars by their private link; papers, notes and highlights from Zotero (#248).
- **Tally**, read-only, on the same computer. New, and not yet tried against a real TallyPrime: check its figures against Tally's own (#248).
- **A voice.** Shodh reads answers aloud on your computer, in English, with two voices. A 65 MB download; off until you turn it on (#248).
- **Built-in models.** Download a model and run it inside Shodh, with no other app (#248).
- **Linux**, x64: a `.deb` and an AppImage (#248).
- **Desktop control** (Windows, off at first). Shodh works in your other apps while you watch. It asks once per app, and before it sends, buys, deletes or submits. Your mouse or Esc stops it (#248).
- **Library sharing** (off at first). Claude Code, Cursor and other AI apps on this computer can search the workspaces you pick (#248).
- **Notifications** open the right place, with buttons to act on them (#248).
- **New motion.** Ask folds into a button that keeps out of the way, and a sent email leaves as a paper plane. Reduced motion is respected (#248).
- **A welcome** that shows you around, and a new Automations page (#248, #249).
- **Faster.** Shodh starts sooner, and long answers no longer hold up typing and clicks (#248, #251).
- **Fixes.** Code mode reaches all its tools (#239). Text in pasted images is read on Mac too (#241). Downloads go on by themselves after a network failure (#248).

## Downloads

| System | File |
| --- | --- |
| Windows 10 or 11 (64-bit) | `Shodh_<version>_x64-setup.exe` |
| macOS 13.3 or later on Apple Silicon (M1 and later) | `Shodh_<version>_aarch64.dmg` |
| Ubuntu 24.04, Debian 13 or later, x64 | `Shodh_<version>_amd64.deb` |
| Other Linux with glibc 2.39 or later, x64, untested | `Shodh_<version>_amd64.AppImage` |
| Android 7 or later, 64-bit phones | `Shodh_<version>_android.apk` |

There is no build for Intel Macs, and no iPhone app in this release.

The installer does not contain the search models (about 620 MB), the OCR model (about 31 MB) or the agent runtime. Shodh downloads each one, checks its SHA-256 hash, and keeps it the first time you need it.

## These builds are not signed

Neither the Windows installer nor the macOS app is signed with a publisher certificate yet, so your system warns you before the first launch. The steps below get past the warning once; later launches open normally.

### Windows: "Windows protected your PC"

1. If your browser says the file "isn't commonly downloaded", open the download list, choose **...** (More actions) next to the file, then **Keep**, then **Show more** and **Keep anyway**.
2. Run `Shodh_<version>_x64-setup.exe`.
3. When Microsoft Defender SmartScreen shows "Windows protected your PC", click **More info**, then **Run anyway**.

The installer installs for your user account only and does not ask for administrator rights.

### macOS: "cannot be opened" or "is damaged"

1. Open the `.dmg` and drag **Shodh** into **Applications**.
2. Open it once from Applications. macOS refuses it ("cannot be opened because Apple cannot check it for malicious software", "Apple could not verify ...", or "is damaged and can't be opened"). Click **Done** or **Cancel**, not **Move to Trash**.
3. Then, depending on your macOS version:
   - **macOS 15 (Sequoia) and later:** open **System Settings → Privacy & Security**, scroll to **Security**, click **Open Anyway** next to the message about Shodh, and confirm with your password.
   - **macOS 14 (Sonoma) and earlier:** in Finder, Control-click (or right-click) **Shodh** in Applications, choose **Open**, then **Open** again in the dialog.

If macOS says the app "is damaged", or the steps above do not offer **Open Anyway**, remove the download quarantine flag in Terminal and open the app again:

```sh
xattr -dr com.apple.quarantine /Applications/Shodh.app
```

## Linux: install the .deb or run the AppImage

On Ubuntu or Debian, in the folder with the download:

```sh
sudo apt install ./Shodh_<version>_amd64.deb
```

Elsewhere, make the AppImage executable and start it:

```sh
chmod +x Shodh_<version>_amd64.AppImage
./Shodh_<version>_amd64.AppImage
```

API keys and sign-ins are saved in the desktop's keyring (GNOME Keyring or KWallet). Code mode commands need Linux 6.2 or later.

## Android: install the APK

Shodh for Android is not in Google Play yet. Install it from this release:

1. On your phone, open this page and download `Shodh_<version>_android.apk`.
2. Open the download. Android asks whether to allow installs from the app you downloaded it with (your browser or Files): choose **Settings**, turn on **Allow from this source**, and go back.
3. Choose **Install**. If Google Play Protect warns about an unknown app, choose **More details**, then **Install anyway**.

You allow that source once; you can turn it off again afterwards. The APK is signed with Shodh's own key, whose SHA-256 certificate fingerprint is `6A:67:45:33:E6:C7:96:B4:C5:92:5E:E3:5C:F2:58:DF:07:E6:BD:A3:24:94:11:10:65:D0:0A:16:B6:06:17:79`. Later versions install over it, and Shodh on your phone offers them when your computer runs a newer Shodh. The phone and the computer must run the same version.
