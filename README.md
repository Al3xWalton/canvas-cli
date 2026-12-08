# canvas-cli

An unofficial command-line tool and MCP server for Canvas and Panopto ReCap.
`canvas` reads your courses, deadlines, announcements, pages and grades,
downloads course files and lecture recordings, and saves lecture transcripts
with chapter headings for note writing. `canvas-mcp` gives the same tools to
an AI agent, so it can answer questions like `what's due this week` or
`write notes from Tuesday's lecture`. It signs in through your browser, so it
works where students can't create Canvas API tokens, and it only reads:
nothing is ever submitted or changed on Canvas.

**Set it up with an agent.** Paste this into Claude Code, Codex or Cursor:

```
Download and set up the unofficial Canvas CLI and its MCP server by following https://github.com/Al3xWalton/canvas-cli/blob/main/SETUP.md
```

**Update it with an agent.** Paste this to get the newest version:

```
Update the unofficial Canvas CLI and its MCP server to the newest version by following https://github.com/Al3xWalton/canvas-cli/blob/main/UPDATE.md
```

Or run `canvas update` to see what's new and `canvas update --apply` to
install it. Agents connected to `canvas-mcp` can call its `update` tool,
which checks for a newer version and returns the same steps.

## Use at your own risk

This is an unofficial tool, provided **as is, without warranty of any kind**.
By using it you accept that:

- **You need explicit permission from your university** to access, download
  and process its content this way, including lecture recordings, course
  files and transcripts. Get that permission before you use the tool.
- You are responsible for following your university's terms, policies and
  copyright rules, and the terms of Canvas (Instructure) and Panopto.
- Downloaded content is for your own permitted use only. Do not share or
  redistribute it.
- **You use it entirely at your own risk.** The author takes no
  responsibility for how it is used, or for any consequence of using it,
  including action taken by your university or any other party.

## Requirements

- macOS
- [`rust`](https://www.rust-lang.org/tools/install)
- Google Chrome (for sign-in)
- [`ffmpeg`](https://ffmpeg.org), optional (only for `recap download --streams`)

## To install

Clone this repository

```bash
git clone https://github.com/Al3xWalton/canvas-cli && cd ./canvas-cli
```

Create a local signing certificate (once), then build and install `canvas`
and `canvas-mcp` to `~/.cargo/bin`

```bash
make setup-signing && make install
```

Tell it where your university's Canvas and ReCap are. It asks for both: your
Canvas address, and the address of any recorded lecture (or just the ReCap host)

```bash
canvas setup
```

Sign in. A Chrome window opens for your university sign-in and MFA, then ReCap

```bash
canvas auth login
```

See what's due

```bash
canvas assignments --due 7d
```

Write a lecture's transcript to the terminal

```bash
canvas recap transcript <viewer-url> --stdout
```

Connect an agent (prints the exact command or config for your client)

```bash
canvas mcp install --client claude
```

## Commands

Name a course by id, code (`ABC1020`) or part of its name. Add `--json` to any
command for machine-readable output.

- `courses`, `assignments --due 7d`, `calendar --days 7d`, `grades [course]`: courses, deadlines, timetable and grades.
- `assignments <link>`, or `assignments --course <course> <assignment>`: read one assignment in full (description, dates, marking, rubric), with the course files its description links to as a ready `files get` command. Name it by its link, its id or part of its name. `assignments --course <course> --all` lists every assignment in a course, including undated ones that only share files.
- `readings <course> [--lecture "week 5"]`: each lecture's books, articles, videos and links, from Canvas modules and pages, Talis Aspire lists and Leganto lists (opened through Canvas with your session), marked essential, recommended or optional where the course says.
- `announcements --since 14d`, `modules <course>`, `pages <course> [page] [--save]`, `discussions <course>`, `quizzes <course>`: course content as Markdown.
- `discussions <course> <topic>`, or `discussions <link>`: read a whole discussion, with every reply threaded under the post it answers. Name the topic by its id from the list, part of its title, or its Canvas link.
- `digest`: what's new since the last run (announcements, assignments, files, recordings), plus what's due soon.
- `files list <course>`: a course's files from the Files tab, modules and links inside module pages.
- `files sync <course|--all> [--linked]`: download new and changed course files to `~/Canvas`. `--linked` also downloads files linked from inside module pages, which is where many courses keep their slides. Page links Canvas no longer serves are reported, not counted as failures.
- `files get <course> <file>...`: download particular files, by id or Canvas file link (e.g. `…/courses/<id>/files/<id>?wrap=1`), to where a sync would put them. Prints each saved path, in the order given. With links only, the course can be left out: `files get <link>...`.
- Links into your own files (`…/users/<id>/files/<id>`) are saved under `My files/<folder>/`. Only your own files: another user's link is refused.
- `files sync` and `files get` take `--root <dir>` to write somewhere other than the configured folder.
- `recap list <course>`, `recap info <recording>`: a course's lecture recordings, with chapters.
- `recap download <recording|course> --latest N`: save lectures as MP4. Interrupted downloads resume.
- `recap transcript <recording|course> [--language all]`: save `.srt` and readable `.txt` transcripts.
- `recap file <course> --into <Lectures folder> --apply`: file recordings into your own `L01 - ...` lecture folders. Without `--apply` it only shows the plan.
- `setup [--canvas-url <url>] [--recap-url <url>]`: set your Canvas and ReCap addresses.
- `auth login [--recap-only] | status | logout`: manage the browser session, kept in the macOS keychain.
- `--help`: see every option.

## Notes

- **Provided as is.** It has only been tested at one university. Canvas and
  Panopto are set up differently from one university to the next, so parts of
  it may not work at yours. There is no warranty: see `LICENSE.md`.
- Not affiliated with or endorsed by Instructure (Canvas) or Panopto. Use it
  only for content you can already access, and follow your university's
  policies on recordings.
- The ReCap download approach was learned from
  [travbend/panopto-downloader](https://github.com/travbend/panopto-downloader).
  No code was taken from it.
- AGPL-3.0-only. See `LICENSE.md`.
