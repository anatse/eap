# Диаграммы последовательностей

```{uml}
@startuml
Разработчик -> Job: Запуск Jenkins job сборки дистрибутива
Job --> Разработчик: Job запущен

Разработчик -> Job: Запрос результата
Разработчик <-- Job: результат Jenkins job сборки дистрибутива
@enduml
```

```{uml}
@startuml
Разработчик -> Job: Запуск Jenkins job сборки Pull Request
Job --> Разработчик: Job запущен

Разработчик -> Job: Запрос результата
Разработчик <-- Job: результат Jenkins job сборки Pull Request
@enduml
```
