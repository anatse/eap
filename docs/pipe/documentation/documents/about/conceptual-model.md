# Концептуальная модель предметной области

```{uml}
@startuml
skinparam defaultTextAlignment center

<style>

rectangle {
  FontSize 0
}

.fileDirConfigs {
  BackGroundColor #e1d5e7
  LineColor #9673a6
}

.fileGlobalSettings {
  BackGroundColor #fff2cc
  LineColor #d6b656
}

.templates {
  BackGroundColor #dae8fc
  LineColor #6c8ebf
}

.components {
  BackGroundColor #d5e8d4
  LineColor #82b366
}

.distr {
  BackGroundColor #F8CECC
  LineColor #B85450
}

</style>

rectangle " " as files #line.dashed {
  file "Описание\nстендозависимых\nпараметров"  as fileStandSettings <<components>>
  file "Описание\nглобальных\nпараметров"       as fileGlobalSettings <<fileGlobalSettings>>
  file "Шаблоны\nманифестов\nOpenShift"         as fileTemplatesManifests <<templates>>
  file "Шаблоны\nданных\n"                      as fileTemplatesData <<templates>>
  
  fileStandSettings   -[hidden] fileGlobalSettings
  fileGlobalSettings  -[hidden] fileTemplatesManifests
  fileTemplatesManifests   -[hidden] fileTemplatesData
}

rectangle " " as components #line.dashed {
  agent "Бинарные\nартефакты\n"           as A1 <<components>>
  agent "Скрипты миграции\nбазы данных\n" as A2 <<components>>
  agent "Файлы\nпрезентационного\nслоя"   as A3 <<components>>
  agent "\nДокументация\n"                as A4 <<components>>

  A1 -[hidden] A2
  A2 -[hidden] A3
  A3 -[hidden] A4
}

file "Справочник\nконфигураций\nразвертывания" as fileDirConfigs <<fileDirConfigs>>

agent "Дистрибутив\nпараметров среды"          as distrEnvSettings <<distr>>
fileDirConfigs     <-   distrEnvSettings: содержит
fileGlobalSettings <--- distrEnvSettings: содержит

agent "Дистрибутив\nконфигурации\nразвертывания" as distrConfigs <<distr>>
files <-- distrConfigs: содержит

agent "Дистрибутив\nбинарных\nартефактов" as distrBinArtf <<distr>>
components    <-- distrBinArtf: содержит
distrConfigs  -> distrBinArtf: ссылается


agent "Дистрибутив\nSolution" as distrSolution <<distr>>
distrConfigs <-- distrSolution: содержит
distrBinArtf <-- distrSolution: содержит

agent "Дистрибутив Bundle" as distrBandle <<distr>>
distrEnvSettings  <-- distrBandle: содержит
distrSolution     <-- distrBandle: является

agent "Дистрибутив\nMonoSolution" as distrMonoSolution <<distr>>
distrSolution <-- distrMonoSolution: является

hide <<fileDirConfigs>> stereotype
hide <<fileGlobalSettings>> stereotype
hide <<templates>> stereotype
hide <<components>> stereotype
hide <<distr>> stereotype
@enduml
```

