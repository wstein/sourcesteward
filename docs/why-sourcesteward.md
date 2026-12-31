# See what your coding agents are doing

[Source Steward 101](examples.md) · [The stw working model](working-model.md)

Coding agents write a lot of code, fast. The question is no longer whether something gets built, but whether you still
know what is being built and whether it is any good.

SourceSteward gives agents a way to express their work. An agent claims what it is working on, keeps its edits together
as a [Change](working-model.md), asks for a review and answers the findings before the Change lands. SourceSteward
records each of these steps.

That helps the quality of the work: a second agent can check the first, findings stay with the Change until someone
resolves them, and earlier versions of a Change stay on record.

For you it adds up to a picture of the work: who is working on what, what waits for review, what has been cleared and
what is still blocked. It rests on commits, versions and verdicts, not on an agent's summary of them.

Underneath, it is ordinary Git. These records are local to your repository, and SourceSteward does not yet require a
review before landing.
