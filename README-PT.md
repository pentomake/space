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
  <a href="README-DE.md">Deutsch</a> | <a href="README.md">English</a> | <a href="README-ES.md">Español</a> | <a href="README-FR.md">Français</a> | <strong>Português</strong> | <a href="README-TR.md">Türkçe</a> | <a href="README-AR.md">العربية</a> | <a href="README-HI.md">हिन्दी</a> | <a href="README-ZH.md">中文</a> | <a href="README-JA.md">日本語</a>
</p>

Space é um controlador de desktop nativo para agentes de código: uma única interface para as CLIs de agentes, ferramentas, projetos e dispositivos com os quais você trabalha todos os dias. Em vez de viver numa aba do navegador ou ficar preso a um único provedor, o Space conduz os agentes de código já instalados nas suas máquinas, de Claude Code a Cursor, enquanto cada sessão, artefato e ajuste fica no seu próprio hardware.

Por baixo da interface, o Space combina um app nativo rápido com um motor de verdade: um serviço local que gerencia sessões, transcrições, terminais e o estado do espaço de trabalho, acessível pelo app ou por um cliente MCP. Linux, macOS e Windows são todos suportados.

---

### Por que o Space

* **Traga o seu agente.** Antigravity, Claude Code, Codex, Cursor, Devin, fx, Grok, Hermes, Muse Code, OpenCode e Pi são todos acionados via seus protocolos nativos ou ACP por meio de uma única interface. Você escolhe o harness e o modelo por conversa, enquanto o Space mantém o fluxo de trabalho consistente, não importa qual agente esteja por trás.

* **Nativo por padrão.** O Space é escrito em Rust e renderizado com GPUI, o framework de UI que está por trás do Zed, incorporado ao projeto e estendido aqui. Sem Electron, sem invólucro de navegador: transcrições em streaming, diffs com destaque de sintaxe e painéis de terminal ao vivo continuam fluidos mesmo em sessões longas.

* **Local primeiro.** Sessões, ajustes e estado do espaço de trabalho vivem no disco, no seu próprio diretório de dados, e o motor inicia no mesmo processo, sem exigir uma conta. Desconectar a rede não interrompe o seu trabalho.

* **Construído para sobreviver ao trabalho real.** As execuções se apoiam em uma fila de comandos durável e um registro de recuperação de falhas, assim uma conversa interrompida continua de onde parou em vez de perder o progresso em um reinício.

* **Um espaço de trabalho completo, não uma caixa de chat.** Junto à conversa, o Space oferece um explorador de arquivos, um terminal PTY embutido, visões de mudanças do Git e de diffs, um painel de pull requests, um navegador integrado e uma paleta de comandos que busca ações, conversas, arquivos do espaço de trabalho e conteúdo de arquivos.

* **Voz, quando você quiser.** O ditado e uma interface de voz em tela cheia rodam sobre um modelo local de reconhecimento de fala, para que suas gravações de áudio nunca precisem sair da máquina.

---

### Agentes suportados

Space fala com cada CLI de agente pelo protocolo que ela realmente usa:

* **Antigravity** (Google): acionado via ACP.
* **Claude Code** (Anthropic): acionado via seu protocolo de streaming nativo.
* **Codex** (OpenAI): acionado via seu protocolo nativo app-server.
* **Cursor**: acionado via o Cursor Agent SDK.
* **Devin** (Cognition): acionado via ACP.
* **fx** (Vercel): acionado via seu servidor ACP nativo.
* **Grok** (xAI): o agente Grok Build, acionado via ACP.
* **Hermes** (Nous Research): acionado via ACP.
* **Muse Code** (Meta): acionado nativamente via o Muse Session Protocol (MSP).
* **OpenCode** (SST): acionado nativamente via seu protocolo de servidor HTTP/SSE.
* **Pi**: acionado via seu protocolo nativo JSONL-RPC.

Cada harness continua sendo uma instalação independente: o Space mostra avisos de atualização na barra lateral em vez de mudar nada às escondidas, e o seletor de harness e modelo da área de escrita permite trocar de agente a cada conversa: planejar com um modelo, implementar com outro.

---

### Conversas

O Space guarda cada sessão localmente, para que o desenvolvimento avance durante dias em vez de morrer dentro de uma única janela: o histórico pode ser pesquisado e retomado, as conversas podem ser renomeadas ou bifurcadas em conversas laterais para explorar uma alternativa sem perder o fio original, e os rascunhos sobrevivem aos reinícios.

A transcrição em si está virtualizada e é analisada de forma incremental: Markdown, destaque de sintaxe, matemática LaTeX, grupos de ferramentas recolhidos e o streaming que permanece fixo na parte inferior continuam fluidos mesmo com milhares de mensagens. O fluxo Send/Steer/Stop da área de escrita permite colocar uma mensagem na fila após um turno em andamento, redirecionar o agente em pleno voo com uma correção ou interrompê-lo diretamente. Quando um agente lhe faz uma pergunta, a resposta acontece na própria conversa, e imagens ou capturas podem ser anexadas exatamente onde está a conversa.

---

### Espaço de trabalho

O Space trata o projeto como parte da conversa, e não como um programa separado:

* **Painel de arquivos**: explorador com estado do Git, renomeações e edições rápidas.
* **Terminal**: abas PTY embutidas com replay delimitado, renderizadas nativamente.
* **Mudanças**: diffs lado a lado e a visão das mudanças do Git, junto ao chat.
* **Pull requests**: um painel dedicado à revisão, comentários e acompanhamento de pendências.
* **Navegador**: uma visualização web de verdade com abas junto ao trabalho, para pré-visualizações e documentação.
* **Appshots**: capture qualquer janela da sua área de trabalho e anexe-a com o contexto de acessibilidade do app, para que o agente veja o que você vê.
* **Paleta de comandos**: um atalho para buscar ações, conversas, arquivos do espaço de trabalho e conteúdo de arquivos.

O painel direito alterna entre arquivos, diffs, terminais, conversas laterais, transcrições de subagentes e o navegador sem que a conversa saia da vista.

---

### Voz

O ditado e uma interface de voz em tela cheia rodam sobre um modelo local de reconhecimento de fala: você fala, o Space digita, e as legendas e a transcrição ao vivo são exibidas na mesma interface. As suas gravações de áudio nunca saem da máquina.

---

### MCP

`space mcp` executa um servidor stdio do Model Context Protocol que age como proxy da API local do motor, permitindo que ferramentas externas e outros agentes conduzam as suas sessões do Space por uma interface padronizada.

---

### Segurança

Encontrou uma vulnerabilidade? Por favor, relate-a em privado em vez de abrir uma issue pública: o processo de relato e os contatos estão em [SECURITY.md](./SECURITY.md).

---

### Contribuir

O Space é desenvolvido abertamente e as contribuições são bem-vindas. Drivers de harness para mais CLIs de agentes, correções na transcrição e no terminal, empacotamento e documentação são todos úteis. Pull requests menores e focados são os mais fáceis de revisar.

Antes de começar uma mudança maior, leia as [diretrizes de contribuição](./CONTRIBUTING.md) e abra uma issue para discutir a direção, para que o trabalho se mantenha coerente com o foco do projeto: local primeiro, desktop nativo. Toda pessoa que participa concorda em seguir o [Código de Conduta](./CODE_OF_CONDUCT.md).

---

### Patrocínio

O Space é construído e mantido por uma pequena equipe, e o patrocínio ajuda a mantê-lo assim: financia o motor nativo e mais harnesses de agentes. Se o Space economiza tempo da sua equipe, entre em contato com [space@pentomake.com](mailto:space@pentomake.com) para se tornar patrocinador.

---

### Licença

O Space é distribuído sob a licença [GPL-3.0](./LICENSE.md).
