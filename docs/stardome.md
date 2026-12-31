# Reviewing with Stardome

Stardome is a separate, optional program that reviews the security of the changes on your computer, without AI. Stardust works the same without it.

Its repository is `termi7805/stardome` on GitHub. While that repository is private, the page is not found unless you have access to it.

## Turning it on

Install it and turn it on in **Settings > Security**. The changes of a session are then reviewed when its agent finishes. You can also ask for a review from the menu of the session or the palette.

## Findings

The session only shows a small sign if there are findings or the review could not finish, and it leads to them. Changes shows each finding next to its line, and `F8` goes from one to the next.

You can ask the agent to fix one from there, or all of them from the menu of the session or the palette. The request is written in the message box, and you send it. When the agent finishes, Changes says what is solved, what is left and what is new.

What a workflow leaves for approval is reviewed too.

Findings only warn, unless the rules that the project or you have chosen make them block: then approving asks for confirmation. The rules can be the same for all your projects, and each project can set its own.

## The security phase of a workflow

Add it from the menu of the workflow or the palette, and choose how many fixes it can ask for. Stardome reviews the changes before the approval, an agent fixes only what blocks and Stardome reviews again. If that is not enough, or the review fails, it stops and asks you.

To have it from the start in new workflows, choose it in **Settings > Security > Set up**, under **New workflows**, for all your projects or for each one.

## What it covers

No findings does not mean that the code is secure. [What is reviewed and what is not](security.md#reviewing-with-stardome).
