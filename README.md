# Unir

Expansor de texto para Windows escrito en Rust. Un **atajo** inserta una plantilla y una **acción** transforma el texto del portapapeles mediante una secuencia de pasos. Ambos se ejecutan al escribir su clave o desde la paleta rápida (`Ctrl + Alt + Espacio`).

## Compilar y ejecutar

Entorno verificado en Windows x64 con Rust y Cargo 1.100.1, edición 2024 y destino `x86_64-pc-windows-msvc`. El paquete de Cargo se llama `rust-app` y el binario se llama `Unir`.

Instala la cadena de herramientas MSVC de Rust, Visual Studio Build Tools con **Desarrollo para el escritorio con C++** y el Windows SDK. GPUI 0.2.2 usa `fxc.exe` para compilar los shaders en `release`. Si no lo encuentra, asigna a `$env:GPUI_FXC_PATH` la ruta completa del ejecutable del SDK.

Desde la raíz del repositorio, en PowerShell, ejecuta los comandos que necesites.

```powershell
cargo test --locked
cargo run --locked --bin Unir
cargo run --locked --bin Unir -- --minimized
cargo build --release --locked --bin Unir
```

El ejecutable optimizado queda en `target\release\Unir.exe`. `--minimized` inicia en la bandeja del sistema. Unir permite una sola instancia por sesión de Windows. Si ya hay una abierta, el segundo proceso intenta mostrarla y termina. **Usa Salir en la bandeja antes de probar otra compilación.** Cerrar la ventana con la X solo la oculta.

## Configuración

[`AppConfig`](src/model.rs) carga `%APPDATA%\Unir\settings.json` al iniciar. En el primer arranque crea una configuración vacía. El documento mínimo válido es `{"commands": {}}`, incluso si solo se usan acciones.

> **Antes de editar el JSON a mano**, sal de Unir y respalda el archivo. Si falla el análisis, la aplicación carga los valores predeterminados en memoria. Un guardado posterior puede sobrescribir el archivo original. Los valores de las plantillas se almacenan en texto plano. Evita guardar credenciales.

### Ejemplo reproducible

```json
{
  "commands": {
    ";log": {
      "type": "PASTE",
      "value": "console.log(${cursor});",
      "activation": "ON_DELIMITER"
    },
    ";ref": {
      "type": "WRITING",
      "value": "Referencia: ${value}"
    }
  },
  "actions": {
    ";in": {
      "activation": "ON_DELIMITER",
      "steps": ["DEDUPE_LINES", "SORT_LINES", "SQL_IN_LIST"]
    },
    ";fila": {
      "steps": [
        { "TO_COLUMN": { "separator": "\\t" } },
        "PASTE_ONE_BY_ONE"
      ]
    }
  },
  "delimiter_key": "TAB",
  "match_mode": "WORD_START",
  "paste_one_by_one": { "cycle": false, "after_paste": "NONE" }
}
```

En un editor de texto externo, con la configuración anterior, comprueba estos casos.

| Entrada | Resultado esperado |
| --- | --- |
| Escribe `;log` y pulsa Tab | Aparece `console.log();` con el cursor entre los paréntesis. |
| Copia `SN012` y escribe `;ref` | Se escribe `Referencia: SN012` al teclear la última letra. |
| Copia tres líneas con `SN003`, `SN001` y `SN003`. Escribe `;in` y pulsa Tab | Se pega `('SN001', 'SN003')`. |
| Copia dos celdas contiguas de una fila de Excel y ejecuta `;fila` dos veces | Cada ejecución pega una celda en orden. La tercera no pega nada hasta que vuelvas a copiar. |

### Reglas de activación

- Usa claves únicas entre `commands` y `actions`, sin espacios y de hasta 64 caracteres. El motor distingue mayúsculas y minúsculas. Si varias claves coinciden en el mismo evento, elige la más larga.
- Cada entrada admite `enabled` (por defecto `true`) y `activation`. `IMMEDIATE` es el valor predeterminado. `ON_DELIMITER` consume la tecla configurada sin modificadores. Evita que una clave inmediata sea el prefijo de otra más larga, ya que se ejecutará antes de terminar de escribirla.
- `PASTE` sustituye `${value}` por el texto del portapapeles y usa el primer `${cursor}` para reposicionar el cursor después del pegado. `WRITING` envía caracteres Unicode, convierte los saltos de línea en Enter y solo interpreta `${value}`.
- La paleta muestra entradas habilitadas. Usa ↑ y ↓ para seleccionar, Enter para ejecutar y Esc para cancelar. La paleta intenta devolver el foco a la ventana de origen.

### Opciones globales

| Campo | Predeterminado | Comportamiento |
| --- | --- | --- |
| `global_enabled` | `true` | Activa la detección de claves escritas. La paleta tiene un control independiente. |
| `palette_enabled` | `true` | Habilita `Ctrl + Alt + Espacio`. |
| `match_mode` | `WORD_START` | Exige inicio de palabra para claves alfanuméricas. Los prefijos como `;` funcionan en cualquier posición. `ANYWHERE` desactiva la restricción. |
| `delimiter_key` | `TAB` | Acepta `TAB`, `SPACE` o `ENTER`. |
| `sql_in_list_max_chars` | `0` | Longitud objetivo por línea para `SQL_IN_LIST`. Cero desactiva el ajuste. |
| `to_line_max_chars` | `0` | Misma regla para `TO_LINE`. Los elementos individuales se conservan completos. |
| `to_line_trailing_comma` | `true` | Conserva el separador elegido antes de cada salto por longitud en `TO_LINE`. |
| `paste_one_by_one.cycle` | `true` | Vuelve a la primera fila al agotar la lista. |
| `paste_one_by_one.after_paste` | `NONE` | Tecla posterior al pegado secuencial. Admite `NONE`, `ENTER`, `TAB` o `DOWN`. |
| `transparency` | `true` | Activa el fondo translúcido. |

El inicio automático se guarda en el valor `Unir` de `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Apunta al ejecutable que activó la opción con el argumento `--minimized`. Si cambias la ubicación del binario, desactiva y reactiva la opción desde la nueva ubicación.

## Procesamiento de acciones

`run_action_pipeline` exige al menos un paso y pasa la salida de cada uno al siguiente. Las operaciones por filas recortan espacios en los extremos y descartan filas vacías.

| Paso | Transformación |
| --- | --- |
| `FORMAT_JSON` | Analiza el texto completo con `serde_json` y lo devuelve con sangría. |
| `DEDUPE_LINES` | Elimina duplicados exactos y conserva la primera aparición. |
| `SORT_LINES` | Ordena por el texto en minúsculas y desempata con el valor original. |
| `TO_LINE` | Une filas con `separator`. Una cadena vacía concatena sin separador. |
| `TO_COLUMN` | Divide cada fila por un separador literal no vacío y descarta los campos vacíos. |
| `SQL_IN_LIST` | Genera una lista entre paréntesis, encierra los valores en comillas simples y duplica las comillas internas. |
| `JSON_ARRAY` | Serializa las filas como un arreglo de cadenas JSON. |
| `PASTE_ONE_BY_ONE` | Entrega una fila por ejecución. Solo aparece una vez y siempre al final. |

Los pasos con parámetros usan objetos como `{"TO_LINE":{"separator":", "}}`. El editor interpreta `\t` como tabulador, `\s` como espacio y `\\` como barra invertida. En JSON hay que escapar cada barra, como en `"\\t"`. El lector también admite los nombres simples `"TO_LINE"` y `"TO_COLUMN"`, que usan coma y tabulador respectivamente.

[`PasteSequences`](src/sequence.rs) mantiene una posición por acción en memoria. Una copia externa reinicia todas las posiciones, aunque el texto sea idéntico. Cambiar los pasos o el formato reconstruye la secuencia afectada. Cambiar `cycle` o `after_paste` conserva la posición. La secuencia avanza cuando se envía el pegado, sin confirmación de la aplicación destino.

## Arquitectura

| Componente | Responsabilidad |
| --- | --- |
| [`main.rs`](src/main.rs) y [`palette.rs`](src/palette.rs) | El hilo de GPUI crea las ventanas, gestiona los editores y recibe solicitudes de la bandeja y la paleta por canales `flume`. |
| [`engine.rs`](src/engine.rs) · `unir-hook` | Instala `WH_KEYBOARD_LL`, ignora eventos inyectados, identifica la ventana activa y compara el texto con las claves habilitadas. Encola un `ExpansionJob` al encontrar una coincidencia. |
| [`engine.rs`](src/engine.rs) · `unir-worker` | Procesa los trabajos en serie, elimina la clave escrita, resuelve la plantilla o acción y envía la entrada mediante `SendInput`. |
| [`clipboard.rs`](src/clipboard.rs) | Lee `CF_UNICODETEXT` y compara la revisión del portapapeles antes de reemplazar o restaurar el texto. |
| [`tray.rs`](src/tray.rs) · `unir-tray` | Gestiona el menú de bandeja y la mensajería Win32. El módulo también controla la instancia única. [`autostart.rs`](src/autostart.rs) gestiona el inicio con Windows. |
| [`visibility.rs`](src/visibility.rs) | Filtra cambios de pantalla y descarta solicitudes de apertura anteriores a un bloqueo o suspensión. |
| [`text_input.rs`](src/text_input.rs), [`scrollbar.rs`](src/scrollbar.rs) y [`theme.rs`](src/theme.rs) | Controles de edición, desplazamiento y apariencia compartidos. |

### Límites que afectan a la depuración

- El motor intenta restaurar únicamente texto Unicode. Una expansión por pegado puede sustituir imágenes, archivos o formatos enriquecidos. Incluso `WRITING` requiere que el motor pueda abrir el portapapeles.
- El motor borra la clave antes de transformar los datos. Si una acción ordinaria falla, puede pegar el mensaje de error. Una acción secuencial que falla al preparar la lista omite el envío.
- El foco puede cambiar mientras se procesa un trabajo. Para aislar un fallo, reproduce primero el caso en el Bloc de notas con datos de prueba. Para problemas de bloqueo o suspensión, filtra la salida de `OutputDebugStringW` por `[Unir]`.

## Desarrollo y pruebas

```powershell
cargo test --locked model::tests
cargo test --locked engine::trigger_tests
cargo test --locked sequence::tests
cargo test --locked visibility::tests
```

Las pruebas cubren el formato de configuración, las transformaciones, los límites de palabra, los delimitadores, el estado secuencial y los mensajes de ventanas Win32. Para verificar el foco y el pegado en aplicaciones externas, usa los casos manuales del ejemplo.

**Agregar una transformación.** Amplía `ActionStep` en [`model.rs`](src/model.rs), actualiza `all`, `code_name`, `label`, `description` y `execute_action_step`. Si admite parámetros, revisa `validate`, `from_json` y `DraftStep` en [`main.rs`](src/main.rs). Añade pruebas de transformación, entrada inválida y serialización de ida y vuelta. Mantén la vista previa libre de efectos sobre el portapapeles y el progreso secuencial.

**Compatibilidad.** La importación desde `%APPDATA%\Ohana\settings.json` combina comandos por clave y convierte `COPY_AND_COMPLETE` en `PASTE`. Las entradas antiguas `JOIN_ROWS` se conservan inactivas. Si se reutiliza su clave para una plantilla, la entrada anterior pasa a `archived_join_rows`.

**Publicar una versión.** Sincroniza `APP_VERSION` en [`main.rs`](src/main.rs) con las versiones numéricas y de texto de [`assets/app.rc`](assets/app.rc). [`build.rs`](build.rs) compila los recursos de Windows. La versión del paquete en [`Cargo.toml`](Cargo.toml) se mantiene por separado.
