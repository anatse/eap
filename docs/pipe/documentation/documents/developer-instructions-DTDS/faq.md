# Часто встречающиеся проблемы и пути их устранения

1. Отсутствие GAV-параметров Solution для заполнения соответствующих параметров Jenkins job

    GAV-параметры собираемого **Solution** следует уточнять у соответствующего **владельца Solution**.
    

2. В переданном дистрибутиве в манифестах не параметризованы пути к образам через переменные `{{ registry }}` и `{{ registry_path }}`.

    В настройках Jenkins job пересборки Docker образов (solution-merger) при указании путей к образам использовать подмену путей по регулярному выражению и указать в качестве значения требуемые переменные.

    В ином случае, если это **Sidecar**, который находится в другом КЭ и `{{ registry_path }}` продукта к нему не подходит, указать вместо `{{ registry_path }}` сразу правильный путь. Например:

    ```yaml
    image_link_mapping:
    "\\$\\{some.custom.registry.path.parameter\\}/<host>/xxx_xxxx/xxxx/some-component-app": "{{ registry }}/{{ registry_path }}/cixxxxxxxx/xxxxxxxx/some-component-app"
    "/<host>/yyy_yyyy/yyyy/some-sidecar": "/yyyyyyy/yyyyyyy/some-sidecar"
    ```
