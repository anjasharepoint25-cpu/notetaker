# Meeting Notetaker – Plan

An app that records **online**, **offline (in-room)** and **hybrid** meetings,
writes down what was said in **English, Indonesian, or a mix of both**, and then
writes the **Minutes of Meeting (MoM)** for you.

---

## 1. What the app does (from the user's point of view)

1. Open the app, type a meeting title, choose the meeting type:
   - **Online** – Zoom / Google Meet / Teams on this computer
   - **Offline** – everyone is in the same room around one laptop/phone
   - **Hybrid** – some people in the room, some joining by call
2. Press **Start**. A timer and a live "listening" indicator show it's working.
3. Press **Stop** when the meeting ends.
4. A few minutes later you get:
   - **Transcript** – who said what and when, in the language they spoke
     (a sentence that mixes "kita perlu follow up sama client" stays as spoken).
   - **MoM** – summary, decisions, action items (who / what / by when),
     open questions. You choose if the MoM is written in English or Indonesian.
5. Edit the MoM if needed, then **export** (Word, PDF) or **copy** it to email/WhatsApp.
6. All past meetings stay in a list you can search.

---

## 2. How each meeting type is handled

| Type | What gets recorded | How speakers are told apart |
|---|---|---|
| **Online** | The computer's sound (other people on the call) **and** your microphone, as two separate tracks | Your mic = "Me"; call sound = remote people, split further by voice |
| **Offline** | One microphone in the room | Split by voice ("Speaker 1, 2, 3…"), you rename them after |
| **Hybrid** | Room mic **and** the call sound, as two tracks | Room track split by voice = in-room people; call track split by voice = remote people |

Key choice: the app **does not send a "bot" into the Zoom/Meet call**. It simply
listens to the computer's own sound. This works with every meeting app, needs no
special permissions from the meeting host, and costs nothing extra.

---

## 3. The building blocks

```
 Record audio  →  Clean up  →  Transcribe (EN/ID/mix)  →  Who spoke?  →  Write MoM  →  Save / Export
```

| Block | Recommended choice | Why |
|---|---|---|
| **Recording** | Mac app capturing mic + system sound (Apple's built-in screen/sound capture, no extra driver) | Works for all 3 meeting types |
| **Transcription** | **Whisper large-v3** (runs on the Mac itself) with language left on *auto*, plus a cloud option as backup | Handles English, Indonesian and switching mid-sentence; free & private when run locally |
| **Custom words** | A "glossary" list (people's names, company terms, product names) fed to the transcriber | Big accuracy boost for names and jargon |
| **Who spoke** | Voice-splitting model (pyannote) | Labels Speaker 1/2/3; you rename once, the app remembers voices later (phase 4) |
| **MoM writing** | Claude (Opus 5.5) with a fixed MoM template | Understands mixed EN/ID well; reliably produces decisions + action items |
| **Storage** | Everything stored on your computer (audio, transcript, MoM) | Privacy; nothing leaves the laptop except the text sent to write the MoM |
| **App screen** | Simple desktop window (Python backend + web-style screen) | Re-uses the Python setup already in this repo |

### MoM template (default)

- Meeting title, date, time, duration
- Attendees (in room / remote)
- Agenda / topics discussed
- Short summary (5–8 bullet points)
- **Decisions made**
- **Action items** – task · owner · due date
- Open questions / follow-ups
- Next meeting (if mentioned)

Language of the MoM: English or Indonesian (your choice), regardless of what
language the meeting was in.

---

## 4. Build phases

Each phase ends with something you can actually use.

### Phase 1 – "Upload a recording, get MoM" ✅ built
- Drop in an audio/video file (e.g. a Zoom recording or phone voice memo)
- Get transcript (EN / ID / mix) + MoM
- Export to Word / PDF
- **Why first:** proves the hardest part (mixed-language accuracy + good MoM)
  before building recording features.

### Phase 2 – Offline meetings: record from the microphone ✅ built (speaker splitting moves to Phase 4)
- Start / Stop button, timer, sound-level indicator
- Auto-save during recording (nothing lost if the laptop crashes)
- Speaker splitting ("Speaker 1, 2…") + rename speakers

### Phase 3 – Online meetings: record the call sound too ✅ built (together with Hybrid: room vs online labels)
- Capture computer sound + your mic as two tracks
- "Me" vs "Remote" labels
- Works with Zoom, Google Meet, Teams, WhatsApp calls

### Phase 4 – Hybrid meetings + smarter speakers (≈ 1–2 weeks)
- Room mic + call sound together
- In-room vs remote people labelled separately
- App remembers voices of regular attendees and names them automatically
- Glossary screen for names and company terms

### Phase 5 – Polish (ongoing)
- Live transcript on screen while the meeting runs
- Search across all past meetings ("what did we decide about the budget?")
- Calendar link: meeting title and attendees filled in automatically
- Send MoM by email / share link
- Phone version for offline meetings (later)

---

## 5. How we'll know it works

- Collect **5–10 real sample recordings**: pure English, pure Indonesian, heavy
  mixing, noisy room, hybrid call.
- For each, check:
  - Transcript: are most words right? Are names right?
  - Speakers: is the right person labelled?
  - MoM: are all decisions and action items captured, with nothing invented?
- Re-run these samples after every change so quality never goes backwards.

---

## 6. Privacy & consent

- Everyone in the meeting should know it's being recorded (show a reminder
  when pressing Start). This also matters under Indonesia's Personal Data
  Protection law (UU PDP).
- Audio and transcripts stay on the computer by default.
- Option to auto-delete audio after the MoM is approved, keeping only text.

---

## 7. Decisions for you (defaults chosen if you don't say otherwise)

| Question | Default |
|---|---|
| Which device first? | **Mac** (Windows / phone later) |
| Transcription on the computer (free, private, a bit slower) or cloud (faster, small cost per hour)? | **On the computer**, cloud as an optional switch |
| Default MoM language | **Indonesian**, switchable to English |
| Just you, or a team sharing meetings? | **Just you** for now |
| Keep it inside this project folder or start a fresh one? | Fresh project folder (this repo currently holds an unrelated "Messy Reporter" tool) |

---

## 8. Main risks

| Risk | What we do about it |
|---|---|
| Heavy EN/ID mixing confuses the transcriber | Detect language per sentence (not per 30 s — that made Whisper translate English into Indonesian in testing), use glossary, test on real samples |
| Far-away voices in a big room are unclear | Recommend an external USB/conference mic for offline & hybrid |
| Long meetings (2h+) are slow to process | Process in chunks while recording; show progress |
| MoM invents something not said | Every action item links back to the transcript moment it came from |
