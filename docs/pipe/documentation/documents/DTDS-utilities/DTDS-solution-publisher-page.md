# Работа с утилитой Solution publisher

## Использование точек расширения

### Точка расширения `sbomCycloedx`

`sbomCycloedx` — точка расширения, в которой выполняется сборка SBOM при помощи универсальной утилиты **cdxgen**.

Доступные параметры:
1. Отключение производится путем заполнения переменной окружения `DISABLE_SBOM_CYCLONEDX` любым значением или указанием в файле конфигурации поля `enabled: false`.
2. Классификатор для SBOM должен настраиваться в параметре Solution Publisher `SBOM_CLASSIFIER`, по умолчанию должно использоваться значение `cyclonedx-distrib`.
3. Через раздел tooling конфигурационных файлов Jenkins job можно изменить версию `cyclonedx`, используемую по умолчанию (`cyclonedx-linux-x64-v0.25.0.zip`), задав ее так:

   ```yaml
   tools:
     cyclonedx: cyclonedx-linux-x64-v0.25.0.zip
   ```

#### Описание работы точки расширения

Точка расширения на стороне publisher выполняется в два этапа.

На первом этапе, `stage: Download_components`, после загрузки компонентов выполняется запуск **cyclonedx cli merge** для всех найденных SBOM в дистрибутиве `-owned`. В результате будет получен общий SBOM.

На втором этапе, `stage: Upload_solution`, выполняется выкладка общего SBOM JSON, в ту же область, в которую ранее был выгружен solution.

Пример структуры собранного дистрибутива продукта:

```yaml
PPP-x.y.z-internal-full.zip
│
├── PPP-x.y.z-cyclonedx[-distrib].json
│
├── PPP-x.y.z-doc-distrib.zip
├── PPP-x.y.z-doc.pom
│
├── PPP-x.y.z-owned-distrib.zip
│       │
│       ├── ССС1-bin-x.y.z-distrib.zip
│       ├── ССС1-bin-x.y.z.pom
│       ├── ССС1-bin-x.y.z-cyclonedx[-distrib].json
│       │
│       ├── ССС1-cfg-x.y.z-distrib.zip
│       ├── ССС1-cfg-x.y.z.pom
│       │
│       ├── ССС2-bin-x.y.z-distrib.zip
│       ├── ССС2-bin-x.y.z.pom
│       ├── ССС2-bin-x.y.z-cyclonedx[-distrib].json
│       │
│       ├── report.json
│       │
│       └── hash-trace.json
│
├── PPP-x.y.z-owned.pom
│
├── PPP-x.y.z-party-distrib.zip
├── PPP-x.y.z-party.pom
│
├── PPP-x.y.z-vendor-distrib.zip
└── PPP-x.y.z-vendor.pom
```

### Точка расширения `extractComponentSWIDtag`

`extractComponentSWIDtag` — точка расширения шаблонизирует все файлы с использованием параметров задания и копирует шаблонизированные файлы в корень архива.

Для корректной работы точки расширения должны быть заполнены следующие параметры в файле **packer.yml**:

```yaml
info:
  creator:
    name: <REG_NAME>  # название организации - создателя тега, идентификатор
    regid: <REG_ID>   # идентификатор организации - создателя тега, идентификатор
  product:
    code: 'ppp'       # код продукта в учетной системе, к которому относится собираемый компонент
    version: 12.5.15  # версия продукта в учетной системе, к которому относится собираемый компонент
    dependencies: '[{"unique_id": "k8s-1.1.0", "tag_creator_regid": "<REG_ID>"}, {"unique_id": "ssm-3.9.0", "tag_creator_regid": "<REG_ID>"}'  # список зависимостей продукта, содержащий другие продукты СБТ (строка в формате JSON) (строка в формате JSON)
```

Для отключения точки расширения предусмотрен строковый параметр `DISABLE_SWIDTAG`, для этого установите его в значении `true`, по умолчанию значение `false`
