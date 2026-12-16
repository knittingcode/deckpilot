---
title: Actions
description: Create actions from the built-in modules and bundled plugins, test them, manage credentials, and allow the capabilities that are off by default.
group: automate
order: 7
---

An action is one thing DeckPilot can do: open an application, read a repository's status, send an HTTP request. You create the actions you need from the action types that the built-in modules and DeckPilot's bundled plugins provide, then use them on keys and in workflows. The library starts empty; nothing is generated for you.

## Creating an action

1. Open **Configure › Action Library** and choose **New action**.
2. **Step 1 of 2: choose what the action does.** Action types are grouped by module; **Search action types** filters them.
3. **Step 2 of 2: name it and set its parameters.** Fill in **Name**, **Icon**, **Key label** (up to 32 characters; `{project.key}` and `{project.name}` are replaced with the active project) and **Description**, then the parameters of the type.
4. **Create action**.

An existing action has **Save**, **Duplicate**, **Run** and **Delete**. **Run** tests the action and shows the result, the message and the output values. It needs the agent to be running and the profile to be the active one. The **Used in** list shows where an action is referenced; deleting a referenced action asks, for each reference, whether to replace or unbind it.

Action types that modify something show the notice **This action changes things** before you save.

## Built-in modules

| Module | Action types |
| --- | --- |
| General | Log message, Delay (Wait is deprecated: saved Waits keep working) |
| Deck | Next page, Previous page, Page indicator, Switch layout, Back to previous layout, Switch profile, Brightness, Random action, Multi Action Switch |
| System | Open application, Open URL, Open file, Open folder, Run command, Program status, CPU usage, Memory usage, Network throughput, Disk space |
| HTTP | HTTP request, Health check |
| Notifications | Show notification, Workflow summary |
| Work Session | No action types; it has its own page and key ([Gestures](../gestures/#the-work-session-key)) |
| Terminal | Run in terminal (macOS and Linux; terminal sessions are not available on Windows) |
| Key Effects | Set Key Effect, Clear Key Effect |

## Bundled plugins

DeckPilot's own plugins come with every installer and provide the developer features. Each can be turned off like any plugin ([Plugins](../plugins/)).

| Plugin | Action types |
| --- | --- |
| Projects | Cycle projects, Select project, Current project, Project repository, Project documentation, Resolve project resource |
| Workspace | Open in editor, Open pages, Open project workspace |
| Git | Repository status, Current branch, Changed files, Last commit, Remote status, Open repository |
| Docker | Docker status, Containers, Compose status, Compose up, Compose down, Compose restart, Container logs |
| GitHub | Current GitHub user, GitHub repository, Open pull requests, Review requests, Checks, Open on GitHub |
| GitLab | Current GitLab user, GitLab project, Open merge requests, Review requests, Pipeline status, Open on GitLab |
| Jira | Current Jira user, Jira issue, Jira issues, Open in Jira |
| Notifications | Workflow notifications on the desktop and in the status bar |
| Workflows | No action types; it provides the Workflows screen |
| Scripts | Run script, Check script |
| Key Effects | Set key effect, Show run status, Clear key effect. It arrives turned off and asks for your consent before it is turned on |

What the modules and plugins deliberately do not do:

- **Git** only reads. It never commits, resets, cleans, checks out, pushes or fetches.
- **GitHub**, **GitLab** and **Jira** only read, with GET requests. GitHub Enterprise Server, self-managed GitLab and Jira Data Center are supported through the plugin's settings.
- **Docker** uses the Docker CLI with Compose v2. Compose down never removes volumes or images.
- **Open URL** accepts `http`, `https` and `mailto` addresses only.
- **CPU usage**, **Memory usage**, **Network throughput** and **Disk space** only read. Their keys show the value live, with a status mark that turns amber or red at the thresholds you set (CPU and memory: 70 % and 90 % by default; disk: 20 % and 10 % free). The values are read only while such a key is shown, at most every 2 seconds (disk: every 30 seconds), and pressing the key reports the current value.

## Turning modules on and off

**Settings › Extensions › Modules** has a switch for each module. Disabling a module hides its pages and action types; the actions, workflows and layouts that use it are kept and shown as **Unavailable** until you enable it again. A module cannot be disabled while an enabled module depends on it.

The modules are built into DeckPilot. Bundled plugins are switched on and off with the plugins, and more actions come from plugins installed from DeckPilot's signed Marketplace; see [Plugins](../plugins/).

## Things that are off until you allow them

Anything that can change your system or reach inside your network is off on every computer until you turn it on there. These switches are in the settings of each module or plugin under **Settings › Extensions**. They are never exported, and importing a configuration cannot turn them on.

| Module or plugin | Switch | What it allows |
| --- | --- | --- |
| System | Allow running commands | **Run command**. It runs only programs you bound as resources, without a shell. |
| Terminal | Allow keys to start terminal sessions | **Run in terminal**, for the allowed executables (macOS and Linux) |
| Docker | The permission to start, stop and restart containers | **Compose up**, **Compose down** and **Compose restart** |
| HTTP | Allow this computer and private networks | Requests to this computer and to the private hosts you list |
| GitHub, GitLab | API host may be on a private network | A self-hosted API host on a private network |
| Jira | Site may be on a private network | A Jira site on a private network |

## Credentials

Tokens and other secrets are stored as credentials, never typed into an action.

Open **Settings › Extensions › HTTP**, card **Credentials**, and choose **Add a credential**: a **Name** (lowercase letters, digits, `.`, `_` and `-`, for example `github.token`), a **Description** and the **Secret**, then **Store credential**.

- A credential is stored encrypted on this computer only. It is never part of a workflow or an export, and it is not shown again after saving; use **Replace secret** to change it.
- An action or a module refers to a credential by its name.
- Credentials are sent only over HTTPS, or to this computer.
- For Jira Cloud the secret is `email:api-token`; Jira Data Center uses a personal access token. GitLab needs a token with the `read_api` scope.
