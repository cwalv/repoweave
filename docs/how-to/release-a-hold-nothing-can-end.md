# Release a hold nothing can end

`rwv doctor` reports a hold it cannot judge and leaves it standing, because whatever holds it may still run: a workspace whose directory is gone, a claim written by another release, a claim from a host this one cannot reach. When the holder is gone for good, a named flag on `rwv doctor --fix` gives the hold up:

```bash
rwv doctor                                            # name each hold, and the line that ends it
rwv doctor --fix --forget-gone-workspace <dir>        # a workspace directory that is gone for good
rwv doctor --fix --release-unreadable-claims <path>   # a claim whose bytes this release does not read
rwv doctor --fix --release-unreachable-claims <path>  # one claim whose holder is on a host this one cannot reach
```

Each flag is refused without `--fix`, and gives up what a holder that still runs would lose; that is the consent it stands for. Bare `--fix` never does it. Before reaching for one, bring back what is missing (a volume not mounted, a directory renamed) or end the operation where it runs, with its `--continue` or `rwv abort`: that costs nothing.

## A workspace directory that is gone

A workspace that may hold an operation, but whose directory is not there, is reported as [`unreadable-holder`](../reference/doctor-findings.md#unreadable-holder). While it is unread, `--fix` keeps the registrations of its checkouts, the leases and landing claims it owns, and every starting state no readable record claims, so nothing a stopped operation there needs is dropped.

```text
[warning: unreadable-holder] core: the directory ../.workweaves/web-app--payments a checkout of project `web-app`'s clone is registered in is not there and no index records it; ... This ends it:
  rwv -C <primary> doctor --fix --forget-gone-workspace ../.workweaves/web-app--payments
```

If the project's workweave index records the directory, delete the workweave by name instead, which also releases the lease and landing claims it owns:

```bash
rwv workweave delete payments --project web-app
```

Where no index records it, run the line the finding prints, from the primary weave:

```bash
rwv doctor --fix --forget-gone-workspace ../.workweaves/web-app--payments
```

It releases every registration of a checkout under that directory, with what only the registration holds in a restore point first, the lease each workspace holds for an operation the directory owns and the landing claims it owns, then runs the fix, which adopts the workweaves the index lacks and clears the rest. It refuses a path that is there, and one at or under which an index records a workweave, naming each with its `rwv workweave delete`. A registration locked with `git worktree lock` refuses the run too, before anything is released: the output prints the line that unlocks it. A path nothing is registered, leased or claimed under releases nothing, and the run says so. The next `rwv doctor` is clean.

## A claim this release cannot read

A landing into a branch holds a claim on it until the landing ends. A claim that names no format this release knows, or holds something else, is [`claim-unreadable`](../reference/doctor-findings.md#claim-unreadable): another release wrote it, or the file is corrupt. No landing takes it over, so a landing into the branch waits on it and then refuses, naming the file and the one command that releases the claim on that branch:

```bash
rwv doctor --fix --project web-app --release-unreadable-claims-on main
```

`--release-unreadable-claims <path>` releases the one claim or takeover guard at the path the finding prints, once for each; it has no form that releases every one, and a path that is none of the run's findings refuses. Both give up the claim a live landing of another release would hold. A file that holds something else by the time the release reaches it is left for the next report. Run either only once the release that took the claim has ended its landing with its own `--continue` or `rwv abort`, or is gone.

## A claim whose holder is on another host

On a filesystem with no file locks, a fetch claim, a workweave-index claim or an owned-digest claim can record a holder on another host, or one this host cannot name. Nothing here can show whether that holder ended, so it is reported as [`claim-holder-unreachable`](../reference/doctor-findings.md#claim-holder-unreachable) and no run takes it over. A write cut short on another host reads the same way, as [`checkout-busy`](../reference/doctor-findings.md#checkout-busy) `other-host`.

Run the verb again from the host the claim names; a holder that has ended there releases it. If that host is gone for good:

```bash
rwv doctor --fix --release-unreachable-claims <path>
```

Whether a holder on another host still runs is a judgment about that holder, so the flag takes the path the finding prints, once for each hold to release: the claim file of a `claim-holder-unreachable`, or the checkout of a `checkout-busy` `other-host`. It has no form that names none, and a path that is none of the run's findings refuses. For a write cut short on that host it names this run the holder, so the checkout reads as [`checkout-interrupted`](../reference/doctor-findings.md#checkout-interrupted) and the verb it names finishes the write. A claim that records something else by the time the release reaches it is left for the next report.

## A run that was cut short and can go neither on nor back

A command that writes can be killed in the middle, and the next command that writes finishes it or takes it back, and says so. A `rwv workweave delete` is only ever taken back. Where it can do neither, because a ref, a file or a link it was to change now stands at something else, or because the record of the run cannot be read, every command that writes in the weave refuses and prints the line that ends that run, with its id:

```text
`rwv member set-recurse-submodules` of 02:49 UTC in <weave>/ didn't end, and this rwv can't read its record (<file>: <why>). Until it has ended, rwv writes nothing in <store>.
The release that wrote it can end it properly: the next command that writes here, run with that version.
Or end it with everything where it stands, giving up what it was still to write: `rwv -C <weave> doctor --end-where-it-stands 1735400000000-0badcafe`
```

The proper end comes first: a release that can read the record ends it properly, which carries it on or takes it back. The second line is there only where one can; where the record is of a later version it says to upgrade. Where not even the start of the record can be read, there is no such line, and the first says that nobody can tell what the run was at.

A record, a file or a folder that can't be read for the moment is told as that, with the system's error. Give back the right to read it, or wait for the program that holds it: the next command that writes there then ends the run by itself.

```bash
rwv -C <weave> doctor --end-where-it-stands <id>
```

It writes nothing but the end of that one run: whatever it was to change stays where it stands, and the output says it in a line each: what was done, each thing that was not with the two places it was to go between, what never ran, what git still has locked, what was moved aside and where the text of the run is kept. Where the run can be read and goes on or back after all, the line does that instead and says so. Where not even its head can be read, the id is the file's name in `.rwv-entries`, and the output says that nobody can tell what the run was at. Exit status 3 says that something stays.

It works as printed from any directory. Run it only once nothing of rwv's still runs there. A run of another release that this one cannot read is better ended by that release, which can finish it; the line gives that up. What the run was to write is then yours to finish by hand, or to leave.

## Related

- [Resume or abort a mid-op sync](./resume-or-abort-mid-op-sync.md) — ending a stopped operation where it runs
- [Reconcile repos with the lock](./reconcile-repos.md) — the other doctor findings that name a checkout's stop
- [`rwv doctor` findings](../reference/doctor-findings.md) — every kind, and what `--fix` does with it
