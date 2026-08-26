# Компонентно-логическая диаграмма

## solution-packer - сборка Solution в стороннюю организацию

```{uml}
@startuml
skinparam linetype ortho
left to right direction
agent "runPacker" as 0
legend top
   Вызываемые компоненты
end legend
rectangle  #line.dashed {

component "createHashTrace" as 1
component "getFileName" as 4
component "addDescription" as 4

}

0 --> 1 : Вызов –
0 --> 4
0 --> 4

@enduml
```

## solution-publisher - сборка пакета Solution и получение для него цифровой подписи

```{uml}
@startuml
skinparam linetype ortho
left to right direction
agent "runPablisher" as 0
legend top
   Вызываемые компоненты
end legend
rectangle  #line.dashed {

component "getFileName" as 1
component "sambaPut" as 1
component "sambaGet" as 2
component "addDescription" as 2

}

0 --> 1 : Вызов –
0 --> 1
0 --> 2
0 --> 2

@enduml
```

## solution-merger - пересборка Docker образов, обновление конфигураций и SDK для компонентов Solution

```{uml}
@startuml
skinparam linetype ortho
left to right direction
agent "mergeSolution" as 0
legend top
   Вызываемые компоненты
end legend
rectangle  #line.dashed {

component "addDescription" as 1
component "withConfiguredNPM" as 1
component "withConfiguredMaven" as 2

}

0 --> 1 : Вызов –
0 --> 1
0 --> 2

@enduml
```

## solution-unpacker - распаковка Solution

```{uml}
@startuml
skinparam linetype ortho
left to right direction
agent "unpackSolution" as 0
legend top
   Вызываемые компоненты
end legend
rectangle  #line.dashed {

component "addDescription" as 1
component "withConfiguredMaven" as 1
component "extendConfigs" as 2
component "JobConfigurator" as 3
component "processComponents" as 9

}

0 --> 1 : Вызов
0 --> 1
0 --> 2
0 --> 3
0 --> 9

@enduml
```
