# 12. Lifecycle state machines for the control plane

**Status:** accepted

## Context

When this ADR was written, the broker's policy state was implicit. A tab was
a `HashMap` entry with no lifecycle: load events (`Event::LoadState`)
reached the shells and were only logged — shell-iced recorded that the
broker tracked no load state of its own — and `Event::Crashed` was logged
without touching state, so a crashed tab was indistinguishable from a
healthy one in broker state (the GUI learned of crashes through logs alone;
the CLI reported them on stdout). Permissions were a de facto state machine
spread across two collections (`permissions`, `pending`) plus the
`permissions.brokered` toggle: unrequested / pending / granted, with denial
leaving no trace. The edge rules that kept this correct — stale prompts
reporting `false`, a toggle flip superseding a pending entry, dedupe of
repeat requests — lived in comments and code, not in a model. Out-of-order
engine events (a `FrameReady` naming an evicted frame) were handled at
runtime with warnings rather than rejected structurally.

ADR-0011 makes verification the goal and names its prerequisite:
invariants must be statable before they can be proved, and "no event is
applied to a dead view" or "denial semantics are X" are not statable over
anonymous maps.

## Decision

Model the control plane's lifecycles explicitly in `browser-core` (the
policy crate; shells and engine keep forwarding validated events only),
in phases:

1. **Tab lifecycle** (first): each tab carries an explicit load outcome —
    loading, ready, failed, crashed — updated where validated engine events
    are applied today, and readable by shells. This gives the UI a real
    state to render instead of inferring health from frame presence, gives
    crashes broker-level visibility, and lets the broker reject events for
    views that no longer exist structurally rather than warning at runtime.
2. **Permission decisions** (second): one explicit state per
    (tab, permission) — not requested, requested, granted — replacing the
    two-collection encoding with a behavior-preserving model. The current
    edge rules become named transitions with tests: a decision on a stale
    prompt changes nothing; a repeat request does not re-prompt; brokering
    toggled off supersedes pending entries. Denial stays trace-free (a
    denied permission can be requested again and re-prompts); remembering
    denials is recorded here as a deliberate non-decision — revisit if
    prompt fatigue or a re-attack surface ever matters.
3. **Load-state transition validation** (optional, last): a legal
    transition table per tab (`Started → Progress* → Complete | Failed`,
    with `Complete`/`Failed` reachable again only via a new `Navigate`),
    used to log — and later reject — deviations instead of accepting any
    order. (`Progress` is on the wire but no engine path emits it today.)

Explicit non-goals: view-id allocation (an invariant, not a machine —
`alloc_view_id`'s never-reuse guarantee stays as is), engine-liveness
latches (already minimal one-shot state machines), media playback state
(informational W3C enum, no security relevance), and anything inside Servo
or the FFI boundary (out of scope per ADR-0011).

## Consequences

**Positive:** invariants become statable — exactly what ADR-0011's proof
target list needs ("no event applied to a dead view", "a decision is only
meaningful for a live request" become transition-table properties, not
comments). Crash visibility and load rendering stop being shell guesswork.
The permission edge rules that are currently comment-enforced become
test-enforced in one place.

**Negative:** `BrowserState` grows a field per tab and event application
grows a branch; the phase-2 refactor touches tested code with no intended
behavior change, so existing tests must be preserved verbatim wherever
semantics are preserved; transition validation (phase 3) risks rejecting
events that are legal today but unexpected — hence log-first, reject-later.

## Reconsideration triggers

- **Verus-class proving:** phases 1-2 landing is the prerequisite ADR-0011
  names; revisit then, not before.
- **Prompt semantics:** if re-prompting after denial ever enables abuse
  (or UX demands memory), the trace-free-denial non-decision is revisited.
- **Phase-3 rejection:** enable only after a log-only observation window
  shows zero legal-but-surprising deviations.
