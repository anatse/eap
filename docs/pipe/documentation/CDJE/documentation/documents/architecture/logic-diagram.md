# Компонентно-логическая диаграмма

```{uml}
@startuml
allow_mixing

title Jenkins job workspace

agent Jenkins
interface Nexus{
  migration-cli
  ..
  config-validation-cli
  ..
  merge-maven-plugin
  ..
  WebSphere Installer
  ..
  Node.js
}
interface "Git" as 1{
  Pipeline Bootstrap
  ..
  Service Job
  ..
  Security Job
  ..
  Deploy Job
  ..
  Orchestration Job
  ..
  AutoTest Job
  ..
  Scheduler Job
}
interface "Git" as 2{
  Ansible Libraries
  ..
  Ansible Scripts
}
interface "Git" as 3{
  Base common
  ..
  Common Resources
}

Jenkins -down-> "https" Nexus
Jenkins -down-> "SSH" 1
Jenkins -down-> "SSH" 2
Jenkins -down-> "SSH" 3

@enduml
```
