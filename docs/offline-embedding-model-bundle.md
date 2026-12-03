# Локальный пакет модели для semantic search

Сервер не должен обращаться к Hugging Face или другому внешнему источнику во
время запуска. Перед запуском нужно положить модель в каталог, заданный
`APP_EMBEDDING_MODEL_DIR`.

По умолчанию это `./data/embedding-model`. Для Kubernetes или Docker лучше
использовать отдельный read-only volume либо включить каталог в образ:

```sh
APP_EMBEDDING_MODEL_DIR=/opt/platform/models/multilingual-e5-small
```

Каталог должен содержать полный набор файлов:

```text
embedding-model/
├── onnx/model.onnx
├── tokenizer.json
├── config.json
├── special_tokens_map.json
└── tokenizer_config.json
```

Допускается также расположение `model.onnx` в корне каталога. Сейчас пакет
рассчитан на `intfloat/multilingual-e5-small` и вектор размерности 384.
Изменение модели или размерности требует отдельной миграции semantic index.

Если файл отсутствует или повреждён, сервер должен завершить инициализацию с
ошибкой, содержащей путь к проблемному файлу. Скрытой загрузки из сети и
молчаливого fallback нет — это обязательное поведение для изолированной
корпоративной среды.

Проверка перед запуском:

```sh
test -r "$APP_EMBEDDING_MODEL_DIR/onnx/model.onnx"
for file in tokenizer.json config.json special_tokens_map.json tokenizer_config.json; do
  test -r "$APP_EMBEDDING_MODEL_DIR/$file"
done
```
