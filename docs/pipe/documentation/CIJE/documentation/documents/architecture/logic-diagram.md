# Компонентно-логическая диаграмма

```{uml}
@startuml
skinparam linetype ortho
left to right direction
legend top
   Схема отражает взаимодействие компонентов на уровне локальных процессов JVM.
   Характер взаимодействий компонентов:
   <b><color:black>runPipeline</color></b> - инициализирует сборку, множество исходящих связей
   <b><color:black>Globals</color></b> - гарантирует получение глобальных параметров, множество входящих связей
   <b><color:black>Steps</color></b> - предоставляет доступ к методам Jenkins, множество входящих связей
   <b><color:black>Builder</color></b> - позволяет воспроизводить сборку, множество входящих связей

   Для всех компонентов взаимодействие осуществляется только через прямые вызовы метода, наследование, реализацию интерфейсов, композицию, делегирование или использование фабрик.
end legend

package "ufs-pipeline" {
    agent "runPipeline" as 0

    package "Инициализация" as Init #ADD8E6 {
      component "Distrib" as 1
      component "ufs_init" as 2
    }

    package "Сборка" as Build #98FB98 {
      component "Builder" as 3
      component "BuilderFactory" as 4
      component "ParallelBuilder" as 5
      component "MvnBuilder" as 6
      component "NpmBuilder" as 7
      component "JenkinsfileBuilder" as 8
      component "ContainerBuilder" as 11
    }

    package "Контейнеры" as Containers #FFA500 {
      component "BuildKit" as 9
      component "Container" as 10
      component "Docker" as 12
      component "DockerBuildX" as 13
      component "DockerfileBuilder" as 14
    }

    package "API и глобальные компоненты" as GlobalAPI #DA70D6 {
      component "ExtensionAPI" as 15
      component "Globals" as 16
      component "UFSResultException" as 30
    }

    package "Интеграции" as Integration #FA8072 {
      component "Sonar" as 18
      component "Template" as 19
      component "Git" as 20
      component "Confluence" as 21
      component "Meta" as 22
      component "StepsJenkins" as 29
      component "Steps" as 32
      component "AbstractMavenRepo" as 33
      component "MultipleServices" as 34
      component "RepositoryService" as 35
      component "Jenkins" as 38
      component "JenkinsResult" as 39
    }

    package "Дополнительные процессы" as Additional #D3D3D3 {
      component "processDownloads" as 23
      component "ufs_stage" as 25
      component "wrapJenkinsfile" as 26
      component "FlatXml" as 59
    }

}
0 --> Init
0 --> Build
0 --> Containers
0 --> GlobalAPI
0 --> Integration
0 --> Additional

Init --> 16
Build --> 16
Containers --> 16
Integration --> 16
Additional --> 16

Init --> 32
Build --> 32
Containers --> 32
GlobalAPI --> 32
Additional --> 32

Build --> 20

Build --> 18

0 --> 2
0 --> 5
0 --> 14
0 --> 22
0 --> 23
0 --> 25
0 --> 29
0 --> 30
0 --> 32
0 --> 34
0 --> 38

3 --> 1
5 --> 1
6 --> 1
7 --> 1
11 --> 1

5 --> 3
6 --> 3
7 --> 3
8 --> 3
11 --> 3

2 --> 4
5 --> 4

4 --> 6

4 --> 7

4 --> 8

14 --> 9

4 --> 10
11 --> 10
14 --> 10

4 --> 11
14 --> 11

4 --> 12
14 --> 12

11 --> 13

18 --> 15

1 --> 19
2 --> 19
21 --> 19

23 --> 21

0 --> 33
1 --> 33

1 --> 35
33 --> 35
34 --> 35

2 --> 38
23 --> 38

38 --> 39
38 --> 59

package "Точки расширения" as Extensions #E3C565 {
    component "AddDescription" as 40
    component "updateVersionConf" as 41

    package "Опциональные точки расширения" as Additional_Extensions #D3D3D3 {
         component "securityChecks" as 27
         component "legacyMavenCoordinates" as 42
         component "analyzeDependencies" as 43
         component "propagateRNFromBinaries" as 44
         component "updateDistribYAML" as 45
         component "makeReleaseNotes" as 46
         component "generateJenkinsFile" as 47
         component "CheckDistrib" as 48
         component "generateSBOMCyclonedx" as 49
         component "generateSBOMTrivy" as 50
         component "gettingConfigXml" as 51
         component "makeDistrForInstallEIP" as 52
         component "MoveDockerfile" as 53
         component "shell" as 54
         component "std5Binaries" as 55
         component "std5Configuration" as 56
         component "std19Sdk" as 57
         component "transformDistrib" as 58
     }
}

Extensions --> 26

2 --> Extensions : Добавление в pipeline
@enduml
```
