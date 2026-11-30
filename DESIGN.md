# Gospel design system

Gospel is an agent command center for a developer working across several projects. The primary surface answers three questions: what is running, what needs me, and which workspace does it belong to?

## Reference lock

Primary: [Linear project issues on Mobbin](https://mobbin.com/screens/ef923b0e-9a40-4fdd-80f2-f3aafb4f36ce). Adapt its persistent navigation, restrained row separators, compact metadata, and clear status hierarchy. Task content carries the emphasis; the surrounding chrome stays quiet.

Secondary: [Motion tasks on Mobbin](https://mobbin.com/screens/0955ab12-2387-492c-a404-07d7f4b55f1d). Adapt explicit workspace attribution and an all-workspace task view. Workspace filtering changes the view, while switching a workspace changes where a new task runs.

The reference screenshots are light interfaces. Gospel retains its existing dark-default theme and Geist typography. Emil Kowalski's interaction principles guide fast feedback, instant repeated navigation, and reduced motion.

| Decision | Implementation | Reason |
| --- | --- | --- |
| Overview first | Command center opens on launch | Several projects stay visible together |
| Tasks are sessions | Each task opens its existing conversation | Avoid a second task model with inconsistent state |
| Workspace always visible | A workspace column, per-row rail labels, and monitor labels | Make project context explicit before opening a task |
| Actual activity | Tool labels, pending approval titles, and response previews | Show what an agent is doing, rather than invented progress |
| Persistent monitoring | Task rail plus a wide-screen activity monitor | Opening a conversation preserves awareness of other runs |
| Low visual noise | Flat surfaces, fine dividers, modest radii | Keep long work sessions easy to scan |

## Foundations

Tokens live in `src/styles/tokens.css`. The existing semantic aliases remain the public styling interface; components should not invent their own palette.

| Token | Dark value | Role |
| --- | --- | --- |
| `--surface-sunken` | `#0b0c0f` | Full-height recessed navigation frame and secondary monitor |
| `--surface-base` | `#131418` | Inset rounded working canvas |
| `--surface-elevated` | `#1a1b21` | Composer, tools, hover feedback |
| `--surface-overlay` | `#23252d` | Selected items and inset controls |
| `--surface-line` | `rgba(255, 255, 255, 0.06)` | Whisper-quiet inset sheet edge and subtle dividers |
| `--text-primary` | `#ededf0` | Titles, conversation, primary information |
| `--text-secondary` | `#b7b8c2` | Task previews and supporting information |
| `--text-muted` | `#9697a3` | Timestamps, metadata, secondary labels |
| `--accent-action` | `#6e64cf` | Primary action, selection and focus |
| `--accent-structure` | `#aba6ee` | Selected navigation and links on dark surfaces |
| `--status-success` | `#79bd9a` | Running work |
| `--accent-signal` | `#dfb56c` | Approval requests and unread replies |
| `--status-error` | Existing semantic error token | Failed tasks and actionable errors |

Light mode swaps surfaces and text, with darker green, amber, and violet foregrounds for contrast. State always includes a written label. Do not reuse the running color for decorative accents.

Geist is the interface and conversation font. Monospace is reserved for code, model names, and compact timers. Main headings are 24–34px, task titles 13px, navigation 12px, supporting text 11–12px, and short metadata 9–10px. Use the existing 4px spacing scale. Default control radius is 6–8px; the composer uses 12px.

## Application structure

The shell uses an **Inset Canvas** frame (validated via prototype against a full-width command ribbon and a headerless floating HUD): on desktop (`>= 1000px`), the 264px task rail spans 100% full window height on `--surface-sunken` (`#0b0c0f`) with no vertical border wall, while the right-hand workspace (`TopBar` + `CommandCenter` / `ChatView`) floats as an inset rounded sheet (`border-radius: 12px`, `margin: 8px 8px 8px 0`) on `--surface-base` (`#131418`) with a 46px borderless context header inside the top of the sheet. Separating navigation from the working canvas via tonal surface depth and an 8px recessed frame eliminates harsh intersecting 1px wireframe borders while keeping the Command Center as the primary focal point.

Home shows All workspaces / Overview and, when applicable, the global running count. It never shows an idle agent, a selected model, or a compute graph. Conversations show their workspace, editable task title, model, and that task's status. A background run cannot change the selected task's status to Acting. Settings stays in the same place across views. Clicking Gospel returns to the command center and leaves the focused task running in the background.

The task rail is 264px wide and stays visible on desktop. Its top bar pairs the Gospel brand mark with a compact New task (`⌘N`) button, followed immediately by the Command center link and a borderless recessed task search input. Below the search bar sit Needs you, Running, and a chronological Recent list (with per-row workspace attribution) using borderless tonal pill rows (`border-radius: 8px`). Its footer anchors the Active workspace selector (name and path) above History & archive access. The workspace selector falls back to the inset context bar when navigation is collapsed.

The command center contains a title, small cross-workspace status summary, status filters, search, workspace filter, and a task list. Rows show title, latest activity, model, workspace, state, and age or elapsed run time. Tasks needing attention come first, followed by running tasks and recent tasks ordered newest first. Rows keep their place while the pointer is over the list. Status filters update as work changes state. Filtering never switches the execution workspace. Counts describe all sessions, while the footer describes the current filtered view. With no tasks, hide empty filters, search, column headings, and zero-count summaries; show a clear first-task instruction and keep the New task action visible.

Selecting a task opens its conversation. The task rail remains available; at 1280px and wider, a 250px monitor also shows other running tasks and tasks needing attention. Each monitor item identifies its workspace and exposes one action: open the task.

The command center never exposes a chat composer, including when empty. Every New task entry point, including the keyboard shortcut, asks which workspace to use, then opens a new chat. Keep this step small and focused: the developer does not need to name a task or write a separate brief.

The workspace defaults visibly to the current project. Use the shared shadcn / Base UI combobox rather than a native select. Search matches project names and folder paths; every option shows both, with a check on the selected project. Add workspace stays available beside the control and in its popup, including when the list or search results are empty. It opens the native folder chooser directly and selects the added folder. Cancelling preserves the current choice. Choosing another saved workspace does not change global execution context until Continue to chat. Without an available model, offer model settings. The chat composer retains its model, variant, and skill controls.

The [Base44 search reference](https://mobbin.com/screens/675ecfd2-b7fc-4e8d-9078-3eeeaddda7c7) and [Replit search reference](https://mobbin.com/screens/84079ae5-99f9-4522-a274-3e81dd83508b) inform the searchable project list and secondary context. The [hilos workspace menu](https://mobbin.com/screens/31c62342-dc6a-4f0c-ba88-55c60028ded9) informs keeping workspace creation alongside selection. Reuse the same project rows, input, and buttons in the global workspace switcher. Shared component styles live in `src/styles/components.css`; the installed Base UI primitives provide popup positioning, pointer and keyboard selection, Escape dismissal, and focus restoration. Frequent picker interactions open and close immediately.

Continue to chat switches to the chosen workspace, saves a session titled New chat there, and focuses its composer. No run begins until the developer sends a message. Saving failures retain the workspace selection and show an inline error; this flow never falls back to an unsaved session. Duplicate submission and navigation during creation are blocked. Other tasks continue running throughout setup and creation.

The first message immediately gives the conversation a short excerpt title. A separate, tool-free model request generates a concise title in the background and persists it without changing conversation history. If naming fails or times out, retain the excerpt. Generate the title once; manual renames always take precedence, including when inference completes late.

Returning to the overview clears the focused session. The conversation composer is available only inside an existing task. Model and variant selection, skills in conversation, cancellation, and provider recovery remain available.

## Conversations and tools

Conversation content uses a centered reading width of 860px. Agent text is unboxed; user messages have a subtle inset surface. Tool activity uses compact disclosure rows, with details available on demand. Do not decorate tool rows with simulated window controls, terminal prompts, large colored borders, or glow effects.

Previews prefer a pending approval title, then a currently calling tool, then public response text. They never show reasoning or raw tool arguments. Session records loaded without messages show an honest continuation prompt until opened. Idle does not imply task completion: there is no persisted completion state in the current session model.

Settings, provider configuration, archive operations, approval cards, and command search reuse the same semantic foundations. Retain their validation and error recovery behavior.

## Interaction and accessibility

Session switching and command search opening are instant. Historical messages do not replay entrance animations. Use brief transform feedback on occasional pointer presses, with no layout animation during task updates. Existing reduced-motion rules disable movement and transitions.

Every control has a visible keyboard focus state. State includes text as well as color. Native select and search controls remain keyboard operable. Important task previews use secondary text, not decorative low-contrast text.

Below 1000px, task navigation becomes an overlay, starts closed, traps keyboard focus while open, and closes with Escape or its scrim. Selecting a task closes navigation. At narrow widths, task rows stack workspace and status below the task content, and the secondary monitor is hidden. The task rail and command center continue to expose background activity.

## Boundaries

No new task database, scheduling, fabricated progress percentages, or additional dependencies. The design uses the existing session manager, activity derivation, workspace provider, and streaming events. Archive behavior and persisted conversation data are unchanged.
