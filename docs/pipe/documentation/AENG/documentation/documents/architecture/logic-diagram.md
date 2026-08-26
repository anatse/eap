# Компонентно-логическая диаграмма

```{uml}
@startuml

title AENG

participant "Дистрибутив AutoInstaller" as A
participant "Jenkins библиотека" as J

J -> A: TCP, Java-процесс

@enduml
```
