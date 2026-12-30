# Raspberry Pi 3 B+ setup (user rbd)

## 1. Build and install the screen program
    ./scripts/build-on-pi.sh            # on the Pi (1-3 hours the first time)  -> /home/rbd/Motiur/freqmon-ui/ui-slint
    PI=rbd@<ip> ./scripts/build-cross.sh   # or on the PC

## 2. Backend
Copy `freqmon_backend.py`, `alert_sound.py`, `upload_specific_date.py`, the `freqmon/` folder and the `sounds/` folder
(Alert.wav, Warning.wav, Emergency.wav, DFDT.wav) to `/home/rbd/Motiur/freqmon/`, then `sudo cp deploy/freqmon-backend.service /etc/systemd/system/`.
For the alert sound: `sudo loginctl enable-linger rbd`.

## 3. Start at boot - choose ONE
* Console mode (no desktop):  `freqmon-ui-console.service`
* Graphics mode (cage):       `freqmon-ui-cage.service`
    sudo cp deploy/freqmon-*.service /etc/systemd/system/ && sudo systemctl daemon-reload
    sudo systemctl enable --now freqmon-backend freqmon-ui-console

## 4. Permissions for the drawer tools - one command
    sudo ./deploy/install-permissions.sh        # from the ui-slint folder, once; then reboot
It installs the sudoers rule (Date & time, Shutdown), the polkit rule (USB mount, power off, Wi-Fi forget)
and the groups. If a button says "Not allowed yet" this has not been run.

| Button      | Needs on the Pi |
|-------------|-----------------|
| Snapshot, Gallery | nothing; pictures go to /home/rbd/Motiur/Gallery (made by the backend) |
| USB export  | `sudo apt install udisks2` |
| Volume      | PipeWire (`wpctl`) running for user rbd (`sudo loginctl enable-linger rbd`), or ALSA (`amixer`) |
| Pi Health   | nothing (`vcgencmd` shows the voltage and power status) |
| Wi-Fi       | NetworkManager (`nmcli`), the default on Raspberry Pi OS |
| Replay      | nothing (plays the stored readings; the old Date & time screen is still in the code but no longer on the drawer) |
| Shutdown    | the permissions above; the password is asked first (settings.json "Password", default tes1234) |
| Restart     | nothing: restarts only the screen program (the backend keeps running) |
| About       | nothing |

## Telegram: alerts and commands (backend)
The same bot sends the alerts and answers commands. The Pi needs internet. It only makes outgoing requests
(long polling), so no router setting is needed.

**Setup**
1. In Telegram open **@BotFather**, send `/newbot`, follow the questions and copy the **token**.
2. Open your new bot in Telegram and send it any message (for example "hi").
3. In a browser open `https://api.telegram.org/bot<TOKEN>/getUpdates`; in the answer find `"chat":{"id":123456789` - that is your **chat id**
   (for a group: add the bot to the group, send a message there; the id starts with `-`).
4. On the Pi create `/home/rbd/Motiur/freqmon/data/telegram.json` (see `deploy/telegram.json.example`), then `chmod 600` it.
5. Install the picture library once: `sudo apt install python3-pil fonts-dejavu-core`
6. Test: `cd /home/rbd/Motiur/freqmon && python3 -m freqmon.telegram --data-dir data "test"` (the phone should buzz), then
   `sudo systemctl restart freqmon-backend`. The log (`journalctl -u freqmon-backend`) says `Telegram alerts: on` and `Telegram commands: on`.

**Alerts** - one message when the frequency enters a WARNING or EMERGENCY band (high or low) or gets worse, one for DFDT and
one for a meter fault, and one when it is back to normal. Alert messages have buttons "Silence 10 min" / "Silence 1 h".
Timing is in `freqmon/config.py` (TELEGRAM_*). Plain "alert" level is not sent.

**Commands** (send `/help` to the bot)
| Command | What it does |
|---|---|
| `/status` | frequency, state, time, meter and internet state, alarm sound, today's min / max / average |
| `/plot [trend\|bars\|combined] [period]` | picture of the history; without a period it shows buttons |
| `/stats [period]` | today's statistics (against yesterday), or the numbers of a period |
| `/events [n]` | last alerts since the program started |
| `/health` | CPU, memory, disk, temperature, voltage, uptime, network, power status |
| `/limits` | limits and the sound settings |
| `/gaps [period]` | times with no stored readings (longer than 1 minute) |
| `/audio`, `/hdmi`, `/jack` | default sound output: HDMI or the 3.5 mm jack (shown in `/status`, restored at start-up). Jack needs `dtparam=audio=on` in `/boot/firmware/config.txt` |
| `/csv period` | readings as CSV files, one per day (more than 8 days asks first) |
| `/upload period` | cloud upload of those days |
| `/report [period]` | summary text and combined picture (yesterday without a period) |
| `/silence [minutes]`, `/unsilence`, `/sound on\|off` | alarm sound |
| `/restart`, `/reboot`, `/shutdown` | each asks you to tap a confirmation button within 45 s |

**Period** (for /plot, /stats, /csv, /upload, /report): `6h`, `30m`, `3d`, `today`, `yesterday`, `2026-11-24`,
`2026-11-20 2026-11-24`, `2026-11-24 10:00 12:00`, `2026-11-24 22:00 2026-11-25 02:30`.
Longest: 7 days for pictures, statistics and reports, 31 days for /csv and /upload.

**Safety** - only the chat in `chat_id` and the chats in `"allowed"` are answered; everything else is ignored (and written to the log).
Commands that were sent while the program was off are not carried out when it starts. `/restart`, `/reboot` and `/shutdown`
need the sudoers rule of `install-permissions.sh`.

**Automatic reports** - in `telegram.json`:
    "reports": [ {"time": "08:00", "period": "yesterday"},
                 {"time": "08:05", "period": "week", "weekday": "mon", "csv": true} ]
`period` is `yesterday`, `24h`, `7d` or `week` (the last Monday-to-Sunday). Each report is sent once a day (at most once on
its `weekday`). If the Pi was off or offline at that time it is sent as soon as it is back; a report that fails is tried again after 5 minutes.

## Alert sounds
The alarm plays the recorded files in `sounds/` (`Alert.wav` for high / low alert, `Warning.wav`, `Emergency.wav`,
`DFDT.wav`). Replace a file to change a sound; keep the name. Per level the Settings screen has only the limit,
the **interval** (start of one play to the start of the next; never shorter than the file) and the **volume**.
Playing needs `pw-play` (package `pipewire-bin`) and `sudo loginctl enable-linger rbd`; numpy is no longer needed.
Old `settings.json` entries for frequency, beep length and wobble are removed the next time the backend starts.

## Recording and the internet
The backend starts to record when it first reaches the internet. After that it does not check again and records until it is
stopped, even if the connection drops. After a backend restart it waits for the first connection again.
