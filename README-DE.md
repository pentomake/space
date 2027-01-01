<p align="center">
  <a href="https://space.pentomake.com">
    <picture>
      <img src="docs\media\readme\space.png" alt="Space">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/pentomake/space/blob/main/LICENSE.md">
    <img src="https://img.shields.io/github/license/pentomake/space?style=for-the-badge&color=red" alt="License">
  </a>
  <a href="https://github.com/pentomake/space/releases">
    <img src="https://img.shields.io/github/v/release/pentomake/space?style=for-the-badge&color=green" alt="Latest Release">
  </a>
  <a href="https://github.com/pentomake/space/blob/main/Cargo.toml">
    <img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fpentomake%2Fspace%2Fmain%2FCargo.toml&query=%24.workspace.package.edition&label=Rust&style=for-the-badge&color=blue" alt="Rust Edition">
  </a>
  <br>
  <strong>Deutsch</strong> | <a href="README.md">English</a> | <a href="README-ES.md">Español</a> | <a href="README-FR.md">Français</a> | <a href="README-PT.md">Português</a> | <a href="README-TR.md">Türkçe</a> | <a href="README-AR.md">العربية</a> | <a href="README-HI.md">हिन्दी</a> | <a href="README-ZH.md">中文</a> | <a href="README-JA.md">日本語</a>
</p>

Space ist ein nativer Desktop-Controller für Coding-Agents: eine einzige Oberfläche für die Agent-CLIs, Tools, Projekte und Geräte, mit denen du täglich arbeitest. Statt in einem Browser-Tab zu leben oder an einen einzigen Anbieter gebunden zu sein, steuert Space die Coding-Agents, die bereits auf deinen Maschinen installiert sind, von Claude Code bis Cursor; jede Session, jedes Artefakt und jede Einstellung bleibt auf deiner eigenen Hardware.

Unter der Oberfläche kombiniert Space eine schnelle native App mit einer echten Engine: einem lokalen Dienst, der Sessions, Transkripte, Terminals und den Zustand des Arbeitsbereichs verwaltet und von der App oder einem MCP-Client erreichbar ist. Linux, macOS und Windows werden alle unterstützt.

---

### Warum Space

* **Bring deinen eigenen Agent mit.** Antigravity, Claude Code, Codex, Cursor, Devin, fx, Grok, Hermes, Muse Code, OpenCode und Pi werden allesamt über ihre nativen Protokolle oder ACP über eine einzige Oberfläche gesteuert. Du wählst Harness und Modell pro Konversation, während Space den Workflow konsistent hält, egal welcher Agent dahinter arbeitet.

* **Nativer Aufbau.** Space ist in Rust geschrieben und mit GPUI gerendert, dem UI-Framework hinter Zed, das hier als Vendor-Code eingebunden und erweitert wird. Kein Electron, kein Browser-Wrapper: Streaming-Transkripte, Diffs mit Syntaxhervorhebung und Live-Terminal-Panels bleiben auch bei langen Sessions flüssig.

* **Local-first.** Sessions, Einstellungen und der Zustand des Arbeitsbereichs liegen auf der Festplatte in deinem eigenen Datenverzeichnis, und die Engine startet im selben Prozess, ohne ein Konto zu verlangen. Wenn du das Netzwerk trennst, läuft deine Arbeit weiter.

* **Gebaut für echte Arbeit.** Ausführungen laufen über eine dauerhafte Befehlswarteschlange und ein Crash-Recovery-Journal: Ein unterbrochenes Gespräch setzt an der Stelle fort, an der es aufgehört hat, statt seinen Fortschritt durch einen Neustart zu verlieren.

* **Ein vollständiger Arbeitsbereich, keine Chatbox.** Neben dem Gespräch bietet Space einen Datei-Explorer, ein eingebettetes PTY-Terminal, Git-Änderungs- und Diff-Ansichten, ein Pull-Request-Panel, einen eingebetteten Browser und eine Befehlspalette, die Aktionen, Konversationen, Arbeitsbereichsdateien und Dateiinhalte durchsucht.

* **Sprache, wann immer du sie willst.** Diktat und eine Vollfenster-Sprachansicht laufen auf einem lokalen Speech-to-Text-Modell, damit deine Audioaufnahmen den Rechner nie verlassen müssen.

---

### Unterstützte Agents

Space spricht jede Agent-CLI über das Protokoll an, das sie tatsächlich spricht:

* **Antigravity** (Google): über ACP gesteuert.
* **Claude Code** (Anthropic): über das native Streaming-Protokoll gesteuert.
* **Codex** (OpenAI): über das native App-Server-Protokoll gesteuert.
* **Cursor**: über das Cursor Agent SDK gesteuert.
* **Devin** (Cognition): über ACP gesteuert.
* **fx** (Vercel): über seinen nativen ACP-Server gesteuert.
* **Grok** (xAI): der Grok Build Agent, über ACP gesteuert.
* **Hermes** (Nous Research): über ACP gesteuert.
* **Muse Code** (Meta): nativ über das Muse Session Protocol (MSP) gesteuert.
* **OpenCode** (SST): nativ über das HTTP/SSE-Serverprotokoll gesteuert.
* **Pi**: über das native JSONL-RPC-Protokoll gesteuert.

Jeder Harness bleibt eine eigenständige Installation: Space zeigt Update-Hinweise in der Seitenleiste an und ändert nichts hinter deinem Rücken; mit der Harness- und Modellauswahl im Eingabebereich lässt sich der Agent pro Konversation wechseln, sodass die Planung bei einem Modell bleiben kann und die Umsetzung bei einem anderen.

---

### Konversationen

Space speichert jede Session lokal, damit sich die Entwicklung über Tage erstrecken kann, statt in einem einzigen Fenster zu enden: Der Verlauf lässt sich durchsuchen und fortsetzen, Konversationen lassen sich umbenennen oder in Side-Chats abzweigen, um eine Alternative auszuprobieren, ohne den ursprünglichen Faden zu verlieren, und Entwürfe überstehen Neustarts.

Das Transkript selbst ist virtualisiert und wird inkrementell verarbeitet: Markdown, Syntaxhervorhebung, LaTeX-Mathematik, eingeklappte Tool-Gruppen und Streaming, das am unteren Ende mitläuft, bleiben auch bei Tausenden von Nachrichten flüssig. Der Send/Steer/Stop-Ablauf im Eingabebereich lässt dich eine Nachricht hinter einem laufenden Durchlauf einreihen, den Agent unterwegs mit einer Korrektur umlenken oder ihn einfach unterbrechen. Wenn ein Agent dir eine Frage stellt, erfolgt die Antwort direkt im Gespräch; Bilder oder aufgenommene Screenshots lassen sich genau dort anhängen, wo die Konversation läuft.

---

### Arbeitsbereich

Space behandelt das Projekt als Teil der Konversation, nicht als separates Programm:

* **Datei-Panel**: Explorer mit Git-Status, Umbenennungen und schnellen Bearbeitungen.
* **Terminal**: eingebettete PTY-Tabs mit begrenztem Replay, nativ gerendert.
* **Änderungen**: Diffs nebeneinander und die Git-Änderungsansicht direkt neben dem Chat.
* **Pull Requests**: ein eigenes Panel für Review, Kommentare und Todo-Tracking.
* **Browser**: eine echte, tabbasierte Webansicht neben der Arbeit, für Vorschauen und Doku.
* **Appshots**: Erfasse ein beliebiges Fenster auf deinem Desktop und hänge es samt dem Accessibility-Kontext der App an, sodass der Agent sieht, was du siehst.
* **Befehlspalette**: ein Tastendruck für Aktionen, Konversationen, Arbeitsbereichsdateien und Dateiinhalte.

Das rechte Panel wechselt zwischen Dateien, Diffs, Terminals, Side-Chats, Sub-Agent-Transkripten und dem Browser, ohne das Gespräch aus dem Blick zu rücken.

---

### Stimme

Diktat und eine Vollfenster-Sprachansicht laufen auf einem lokalen Speech-to-Text-Modell: Du sprichst, Space tippt, und Untertitel sowie Live-Transkription erscheinen in derselben Oberfläche. Deine Aufnahmen verlassen den Rechner nie.

---

### MCP

`space mcp` startet einen stdio-Server für das Model Context Protocol, der die lokale API der Engine weiterreicht, sodass externe Tools und andere Agents deine Space-Sessions über eine standardisierte Schnittstelle steuern können.

---

### Sicherheit

Hast du eine Schwachstelle gefunden, melde sie bitte vertraulich statt über ein öffentliches Issue; der Meldeprozess und die Kontaktdaten stehen in [SECURITY.md](./SECURITY.md).

---

### Beiträge

Space wird offen entwickelt, und Beiträge sind willkommen. Harness-Treiber für weitere Agent-CLIs, Korrekturen an Transkript und Terminal, Paketierung und Dokumentation sind alle nützlich. Kleinere, fokussierte Pull Requests lassen sich am leichtesten prüfen.

Bevor du eine größere Änderung beginnst, lies die [Beitragsrichtlinien](./CONTRIBUTING.md) und eröffne ein Issue, um die Richtung zu besprechen, damit die Arbeit auf den lokalen, nativen Desktop-Fokus des Projekts ausgerichtet bleibt. Alle Teilnehmenden stimmen zu, den [Verhaltenskodex](./CODE_OF_CONDUCT.md) einzuhalten.

---

### Sponsor

Space wird von einem kleinen Team entwickelt und gepflegt, und Sponsoring sorgt dafür, dass das so bleibt: Es finanziert die native Engine und mehr Agent-Harnesses. Wenn Space deinem Team Zeit spart, wende dich an [space@pentomake.com](mailto:space@pentomake.com), um Sponsor zu werden.

---

### Lizenz

Space steht unter der [GPL-3.0-Lizenz](./LICENSE.md).
