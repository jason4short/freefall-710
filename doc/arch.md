# FreeFall 800 Firmware Architecture
## Tasks
FreeFall 800 firmware makes heavy use of the embassy async tasks for separation of components. This diagram shows the overall structure of the project with the communication channels between them:

```plantuml
::include{file=tasks.puml}
```

## UI Interface State Machine

The front panel UIs for FreeFall are implemented as state machines. Since different hardware models require different interaction patterns, model defines it's own state machine, state to display rendering logic, and display controller.

### UI state machine for Gravity 800 style controllers

```plantuml
::include{file=front_panel_ui_800.puml}
```

### UI state machine for Gravity XT controller

```plantuml
::include{file=front_panel_ui_xt.puml}
```
