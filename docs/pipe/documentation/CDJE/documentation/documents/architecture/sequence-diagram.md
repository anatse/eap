# Диаграммы последовательностей

![](./resources/image2021-5-26_11-57-8_1.png)

![](./resources/image2021-5-26_11-57-8_2.png)

```{uml}
@startuml

title Настройка параметров среды

Actor "Оператор сервиса" as A

A -> Bitbucket: Выбор версии дистрибутива с параметрами среды
A -> Job: Запуск Service job
A -> Bitbucket: Задает значения в репозитории с параметрами среды

@enduml
```

![](./resources/image2021-5-26_11-57-8_4.png)

![](./resources/image2021-5-26_11-57-8_5.png)
