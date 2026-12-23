## Before you update from 0.0.11

- **There is no way back to 0.0.11.** 0.0.12 updates the app database and moves your tasks into it. 0.0.11 cannot open it afterwards, so it would show no tasks, Inbox, workspaces or Activity. To keep the option, quit Shodh and copy its data folder first (`%APPDATA%\com.shodh.rag-app` on Windows, `~/Library/Application Support/com.shodh.rag-app` on macOS).
- **Update the phone too.** The phone and the computer must run the same version. Until both run 0.0.12, the phone shows "Update needed" and keeps its pairing.

## Changed behaviour

**Local-only mode** (#231)

- It blocks every download, including the search models on first run. A new install with Local-only on has no search until you turn it off in **Settings → Privacy**. The OCR model and the agent runtime are not downloaded either. Files already downloaded keep working.
- Turning it on stops every running answer, on local models too.
- LM Studio or Ollama at an address other than this computer's own (`localhost`, `127.0.0.1`) counts as cloud, and is refused.
- MCP servers on another computer are refused. Servers started on this computer still run.
- Saving an API key and checking sign-ins are refused.

**Sign-ins** (#230)

- GitHub Copilot and Google Gemini sign-ins are removed. Their saved sign-ins are deleted.
- If one of them was your model, Shodh switches once to your backup model, or else the next model you picked that is not billed per token, and says so in the Inbox. Automations that used one now use the chat's model.
- New: Google Antigravity sign-in. Before it opens, Shodh warns: "Uses Antigravity's own sign-in. Google may restrict your account."

**Base URLs** (#226)

- The OpenAI and OpenRouter base URL settings are removed. They never took effect: answers, and your key, went to OpenAI or OpenRouter directly, not to your gateway.
- A saved address is removed once, with an Inbox notice.
- For a gateway or your own server, use **Settings → Model → Connect → Your own API** (#227, #229).

## What's new in 0.0.12

- **Inbox.** Attention and Info tabs; only what needs you is counted (#202).
- **What's new.** One Inbox note when files are added to a watched folder (#203).
- **Paper alerts.** New papers from arXiv, OpenAlex and Semantic Scholar on your topics, with topics suggested from your library. Only the words you approve are sent (#204).
- **Automations.** Describe one and Shodh drafts it. They run on a schedule, on new files or on new papers. Changes wait for your OK, and chat keeps priority on your model limits. Settings → Model shows today's model calls (#209, #210, #212).
- **Repeating tasks** on one scheduler, and **Continue** for an answer stopped when Shodh closed (#199, #220).
- **Issues and projects.** Tasks become Linear-like issues: statuses, priorities, sub-issues, links, labels, history and keyboard shortcuts (#221, #222). The assistant can manage them (#224). On the phone: an issue page for status, priority, due date and checklist (#225).
- **Live preview while building.** Creator's page shows live in Artifacts, with the chat and voice input floating over it (#198). Ask offers **Build in Creator** when you ask it to build a page (#219). Creator no longer fails its safety check at start (#201).
- **Composer.** One row of controls and one mode menu (#189, #190, #207). The chat floats bottom-right on every view (#191).
- **Answers show their work.** Steps fold into one line, with one view for plan, progress and summary. HTML previews inline. Approvals sit above the message box. Mode and model lock while answering (#208, #216).
- **Desktop UI pass.** One page frame, a reading column, a rail to jump between questions, fast long lists, shorter text, layouts ready for other languages (#214, #215, #217).
- **Your own API.** Connect Sarvam or any OpenAI-compatible server (vLLM, a gateway) in Settings → Model (#227, #229, #233).
- **Local-only audit.** Every outbound path is refused in the app itself, not only in the window (#231).
- **Phone.** Shorter text, placeholders that fit, one connected status (#218, #219).
- **Fixes.** A change made while saving is paused now says it was not saved. A PDF artifact whose file is not indexed offers **Open in default app** (#232). A task you delete after the update stays deleted (#234).
- **Thanks, John (Portll on GitHub).** With Core ML turned on (`SHODH_CORE_ML=1`), in-app chat on Apple Silicon keeps the graphics card while it answers (#187).
- **Release and CI.** Update bundles and the APK are signed in jobs that run no build code, signatures must be prehashed, and caches and tests are steadier (#186, #188, #194, #197, #205, #211, #228, #234). A shorter README and a website (#206, #223).

## Downloads

| System | File |
| --- | --- |
| Windows 10 or 11 (64-bit) | `Shodh_<version>_x64-setup.exe` |
| macOS 13.3 or later on Apple Silicon (M1 and later) | `Shodh_<version>_aarch64.dmg` |
| Ubuntu 24.04, Debian 13 or later, x64 (from 0.0.13) | `Shodh_<version>_amd64.deb` |
| Other Linux with glibc 2.39 or later, x64, untested (from 0.0.13) | `Shodh_<version>_amd64.AppImage` |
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
