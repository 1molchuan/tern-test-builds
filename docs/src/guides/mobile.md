# Tern on iPhone, iPad and Android

Tern on a phone or tablet is a window onto the sessions of your computer:
the terminals, agent chats and tabs run on the computer, and the app shows
and drives them over Tern's remote connection. This page covers getting the
app, pairing it with a computer, and adding hosts by hand.

## Getting the app

Tern ships to mobile with every release (see the release notes), from the
same place as the desktop builds:
[build.stencil.so/tern](https://build.stencil.so/tern).

| Platform | What you get |
| --- | --- |
| iPhone and iPad | A TestFlight beta. The product page links it under iOS; on an iPhone or iPad the page's download button opens it. The invite is [testflight.apple.com/join/YsjtxpR9](https://testflight.apple.com/join/YsjtxpR9). Install Apple's TestFlight app first. |
| Android (arm64) | An APK on the product page. Android installs it once you allow installing apps from your browser. The app does not update itself: install the next release's APK over it. |

Tern's builds are behind its waitlist: sign in on build.stencil.so with the
account that was let in. If you are not in yet, join the waitlist there; you
get an email ("You're in: Tern") with the download link once you are
admitted.

## Pairing with your computer

Pairing needs Tern on the computer and the app on the phone, nothing else.

1. On the computer, open the command palette and choose **Connect from
   mobile…**.
2. If remote access is off, the sheet says so: choose **Allow connections
   from your devices**. This installs and starts your own remote service, as
   `tern remote install --user` would.
3. The sheet shows a QR code with the computer's name and a countdown. A
   code works once, for 10 minutes; **New code** replaces it.
4. On the phone, open Tern and tap **Scan the code**, or point the Camera app
   at the code and open the link in Tern.
5. The sheet turns to **Connected** and closes. Your sessions appear on the
   phone.

The code carries the computer's host key, so the phone trusts that computer
without asking, and its addresses on each private network it is on; the
phone connects by whichever answers first. Pairing adds the phone's key to
your `authorized_keys`, so later connections need no code.

## Adding a host by address

On the phone's first screen, **Add a host by address** connects to a host
you name instead of scanning a code.
