# UX Walkthrough Report

## Test Date
23 December 2026 | Environment: a throwaway local copy of version c8fde3e, the one that is live on du-h.com. Web app in Firefox, scripted. The desktop app was not walked.

## Critical Path Tested
There is no MVP-SPEC.md. The path is that of `spec/interface/FirstLaunch.pi`: sign in, create a vault, save and test the recovery kit, store a first file and see it.

## Timeline & Key Moments

Times are estimates for a person: 200 words a minute, plus clicks, typing and file dialogs. The program itself is quick; creating the vault takes 3 s.

| Time | Action | Outcome | Clarity |
|------|--------|---------|---------|
| 0:00 | Opens the site | "Sign in", and nothing on what this is | Confusing |
| 0:10 | Signs in (local test provider, not Pocket ID) | "Set up this browser" | Somewhat clear |
| 0:45 | Has to choose; "Join an existing vault" is the highlighted one | Wrong for a new person, and ends in a raw error | Confusing |
| 1:05 | Reads what the operator sees | Plain words, honest | Clear |
| 1:30 | Unlock passphrase, twice | Vault created | Somewhat clear |
| 2:15 | Saves the recovery kit | "Save it again" stays the highlighted button | Somewhat clear |
| 2:55 | Finds the kit file again to test it | Straight into the vault, no word that it worked | Somewhat clear |
| 3:15 | "Upload files" | Picture with a thumbnail | Clear |
| 3:40 | Double-clicks it | Large preview | Clear |

| Metric | Standard | Actual | Status |
|---|---|---|---|
| Time to first value | <3 min | about 3.5 min (estimate, without making an account) | YELLOW |
| Clicks to value | <5 | 11 to a stored file, 13 to its preview | RED |
| Confusion points | 0 | 7 | RED |

Part of the length is deliberate: the kit steps protect the person. They should stay.

## Confusion Points Found

### 1. Closing or reloading the tab before the kit is saved loses the kit for good
- **What happened**: created the vault, reloaded on "Save the recovery kit", unlocked. The vault opened. Settings says "No kit was saved. If you lose this browser, the files are lost", and offers only to test or renew a kit that does not exist.
- **Why it's a problem**: the key of the kit is only in the memory of that tab. Neither the web app nor the command line has a way to make another kit. The person can go on storing files that a lost browser destroys.
- **Severity**: RED
- **Recommended fix**: keep the unsaved kit sealed with the device keys until it is tested, return to this step after unlocking, and put "Save the kit" in Settings. The specified recovery key rotation would later help vaults that are already in this state.

### 2. The highlighted first button is the wrong one, and fails with a raw error
- **What happened**: clicked "Join an existing vault" on an account without one: "The service: badRequest: the account has no single vault; name the vault".
- **Severity**: RED
- **Recommended fix**: ask the service whether the account has a vault, and highlight "Create" when it has none. Say "This account has no vault yet. Create one."

### 3. A false promise about a forgotten passphrase
- **What happened**: the passphrase step of a new vault says "If you forget it, you pair this browser again." Pairing needs another device of the owner, and a new person has none.
- **Severity**: RED
- **Recommended fix**: "If you forget it and have no other device, only the recovery kit can bring your files back."

### 4. A new unlock passphrase is typed once
- **What happened**: Settings has one hidden field for it, with no repeat. A typing mistake locks the person out, with the result of point 3. Found in the code.
- **Severity**: RED
- **Recommended fix**: a second field, as in the setup.

### 5. The first page does not say what the product is
- **What happened**: "Sign in", the address of the identity provider and "It does not unlock your files". The tab says "Drive".
- **Severity**: YELLOW
- **Recommended fix**: one sentence: "Private storage for your files. Only your devices can read them."

### 6. The setup talks people out of the setup
- **What happened**: "the desktop client is the better place", without a link or a way to get it.
- **Severity**: YELLOW
- **Recommended fix**: link to it, or move the advice to the kit step.

### 7. Internal words
- **What happened**: "probe file", "catalog committed", "segment", "receipt", "server-local", "witness key"; the vault is called "Vault 8aa662a8" until someone finds Settings.
- **Severity**: YELLOW
- **Recommended fix**: ask for the name of the vault during setup; plainer words on the first line, details below. The six symbols stay as they are.

## Error State Testing

| Tried | The person sees | |
|---|---|---|
| Passphrase too short | "Use at least 10 characters." (only after trying) | Good |
| Two different entries | "The two entries differ." | Good |
| Wrong file as the kit | "The kit file has no key block; is this a recovery kit?" | Good |
| Wrong unlock passphrase | "The passphrase does not open this device." | Good |
| Name in use, or with a slash | Says so in the dialog and keeps the name | Good |
| Sign-in refused, expired, failed | A sentence for each | Good |
| Join without a vault | "The service: badRequest: ..." | **Bad** |
| New folder while the service is down | A message that it is unreachable, and the folder is dropped; the banner says "changes wait until it answers" | **Misleading** |
| Upload while the service is down | Transfers says "Needs you" with "Try again" | Good |

**Status**: YELLOW

## Mobile Experience

At 390 x 844 in a desktop Firefox; not on a real phone.

- **Responsive**: Yes. The whole path works and nothing overflows sideways.
- **Load time on 4G**: not tested. The first visit downloads about 0.7 MB, compressed.
- **Problems**: the menu stays open after Escape and after a tap beside it; one tap only selects a file, and opening it needs a double tap or the Actions menu; the toolbar takes three rows; "Drop files here" makes no sense on a phone.
- **Touch targets**: too small. Buttons are 28 px high; 44 px is the usual advice.
- **Status**: YELLOW

## Accessibility Basics

- **Images**: every image has an alt attribute.
- **Form labels**: every field has one.
- **Names of buttons**: Upload and New folder have no name for a screen reader at phone width, because their text is hidden. This fails WCAG A.
- **Keyboard navigation**: every main control is reached with Tab. The focus ring is in the styles, but could not be confirmed in this test browser.
- **Color contrast**: every measured text passes AA in the light theme. The dark theme was not measured.
- **Screen reader**: not run. Inside the vault there is no main heading, the file page has no main landmark, and the tab title is always "Drive".
- **Status**: YELLOW

## Overall Assessment: Mom Test

She would hesitate on the first page, may click the wrong highlighted button on the second, and then get through. After the setup, storing and seeing a file is easy. The danger is not that she gets stuck but that she closes the tab at the wrong moment and never learns what it cost her.

## Critical Issues (Must Fix Before Launch)

1. The kit can be lost for good during setup (1)
2. "Join" is highlighted for new people and fails with a raw error (2)
3. The false promise about a forgotten passphrase (3)
4. The new passphrase is typed only once (4)

## Important Issues (Fix next)

1. Upload and New folder have no name on phones
2. The phone menu does not close; buttons are small; opening a file takes a double tap
3. "Changes wait until it answers" is not true for a new folder
4. The first page does not say what this is; the vault has no name from the start

## Recommended Fixes (Priority Order)

### Small
- Points 3, 4 and 5; names for the phone buttons; closing the phone menu; the wording of the offline banner; "Continue" highlighted once the kit is saved; headings and tab titles

### Medium
- Point 1 with its specification and tests; point 2; phone sizes and one tap to open; the name of the vault in the setup

### Larger
- Recovery key rotation, for vaults that have no kit

## What Was Fixed

All seven confusion points, the misleading offline message, the phone and the
accessibility findings are fixed in the code, with tests in
`web/app/test/e2e.mjs`. Found on the way and fixed too:

- **The right-click menu of the web app opened outside the window**, so nobody could see it. The walkthrough above missed this.
- Two light-theme colours were too pale on a tinted surface: 3.6 to 1 for the warning colour and 4.1 to 1 for the red, where AA asks for 4.5. The dark theme passes.

A design review of both apps followed. What it changed:

- **Settings and Storage open with their one important fact**, beside its evidence mark: whether the recovery kit works, and how many places hold the vault.
- **Nothing says "empty" or "none" before it was read.** Trash, devices, copies, deletion plans and versions show that they load, or why they failed.
- **Back and Forward work.** Back used to leave the page, which locks the vault.
- The kit asks for a passphrase only when the chosen file has one, and the same file can be chosen again after a failed test.
- Transfers are grouped by what needs the owner; only what moves has a bar, and a reason is never cut off.
- Errors stand beside their field. Passphrases can be shown while typing.
- The sidebar of both apps has the folders, transfers and trash at the top. The desktop app got the folder tree.
- Every page before the vault opens names the product and the server.

Still open:

- A vault that lost its kit under the earlier version cannot get a new one. Settings now says so and what to do. The remedy is the recovery key rotation.
- No test on a real phone, over 4G, with a screen reader, or with a real person.
- The focus ring could not be confirmed in the test browser.

## Sign-off (of the version that was walked)

- **Ready for launch?**: NO for new people. For the present owner it is usable, once Settings shows that the kit was tested.
- **Top blocker**: the recovery kit that can be lost during setup
- **Severity if shipped as-is**: a person can lose every file without having done anything unusual

**Tester**: Claude, as a simulated first-time user. No real person was observed.
**Date**: 23 December 2026
