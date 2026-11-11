# LimpiezaMetadatos

Aplicación de escritorio para Windows que purga metadatos de archivos en lote.
Arrastras archivos a la ventana y quedan **reemplazados en su sitio**, sin
metadatos, con una copia recuperable en cuarentena.

## Estado

| Fase | Entrega | Estado |
|---|---|---|
| 0 | Workspace + la ventana arranca y recibe archivos arrastrados | hecho |
| 1 | Rieles de seguridad: detección, bloqueo, respaldo, escritura atómica | hecho |
| 2 | Motores OOXML + JPEG/PNG/WebP/GIF | hecho |
| 3 | Lista virtualizada, panel de detalle, cuarentena, ajustes | hecho |
| 4 | PDF + ODF + Office legado (CFB) | hecho |
| 5 | Reserva ExifTool en modo `-stay_open` + empaquetado | hecho |
| 6 | Rendimiento, batería de pruebas, instalador NSIS | hecho |

90 pruebas, todas ejecutables con `cargo test -p mdclean-core`.

## Qué limpia

| Formato | Motor | Qué se le quita |
|---|---|---|
| Word, Excel, PowerPoint | `ooxml` | propiedades, miniatura, rsids, plantilla adjunta, autores de cambios, impresora, EXIF de las imágenes de dentro |
| PDF | `pdf` | `/Info` (propiedades personalizadas incluidas), XMP, `/PieceInfo`, `/ID`, autor y fecha de cada comentario, actualizaciones incrementales |
| OpenDocument | `odf` | `meta.xml` entero, impresora y su `DEVMODE`, rutas de la instalación, miniatura, autoría de cambios y comentarios |
| Office 97-2003 | `cfb` | conjuntos de propiedades OLE, usuario de Excel (`WriteAccess`), último usuario de PowerPoint, fechas de los almacenamientos |
| JPEG, PNG, WebP, GIF | `jpeg`…`gif` | EXIF, XMP, IPTC, comentarios, fechas — sin recodificar |
| TIFF, RAW, HEIC, vídeo, audio… | `exiftool` | todo lo que ExifTool sabe quitar, menos el color |

En todos: los **flujos alternos NTFS** (el `Zone.Identifier` que dice de qué
URL se descargó el archivo) y, en los formatos ZIP, la **fecha de cada entrada**
del paquete.

Lo único que sigue pasando intacto es un **ZIP suelto** que no sea ningún
paquete conocido: se recorre toda la tubería real —respaldo, temporal,
intercambio atómico, purga de flujos— pero el contenido no se toca, y el
informe lo dice.

## La ventana

- **Cada tarjeta dice qué estaba filtrando el archivo**, no cuántos campos:
  «33 campos · Autor · Autor de cambios · EXIF (cámara, fecha y GPS) · +27
  más». Lo que identifica a una persona o a una máquina va en ámbar.
- **Clic en una tarjeta** (o ↑/↓ con la lista enfocada) abre el panel de
  detalle: cifras de antes y después, los avisos del motor y cada campo
  borrado con su valor anterior, agrupado por dónde vivía dentro del
  archivo. Desde ahí se restaura el original, se abre la carpeta o se quita
  de la lista. Esc lo cierra; Supr quita la tarjeta seleccionada.
- **Cuarentena**: todos los respaldos del manifiesto, agrupados por día, con
  botón Restaurar. Sobrevive al cierre de la app: se puede deshacer una
  limpieza de la semana pasada.
- **Ctrl+O** abre el selector. La app también acepta rutas por línea de
  comandos — vale para «Abrir con», «Enviar a» y soltar archivos sobre el
  icono del ejecutable — y las encola como si las hubieran arrastrado.
- Los ajustes se recuerdan entre sesiones.

## Estructura

```
core/     mdclean-core — lógica pura, sin Tauri, testeable con `cargo test`
  detect.rs   tipo real por magic bytes, nunca por extensión
  lock.rs     Restart Manager + vigilancia hasta que se libere el archivo
  atomic.rs   barandillas, cuarentena, temporal con fsync, ReplaceFileW
  ads.rs      flujos alternos NTFS (Zone.Identifier)
  report.rs   qué se borró y en qué estado quedó cada archivo
  engines/
    ooxml.rs    paquetes de Office: descose relaciones y content-types
    odf.rs      OpenDocument: meta.xml, settings.xml, manifiesto
    pdf.rs      PDF: /Info, XMP, /PieceInfo, /ID, comentarios
    cfb.rs      Office 97-2003: conjuntos de propiedades OLE
    image.rs    JPEG/PNG/WebP/GIF sin recodificar
    exiftool.rs reserva en `-stay_open` para todo lo demás
    xml.rs      bisturí XML en flujo, compartido por los motores
app/      la ventana: Tauri 2 + WebView2
  src/        comandos y amortiguador de eventos de 16 ms
  ui/src/     Vite + TypeScript, sin framework
    queue.ts    lista virtualizada con selección y teclado
    card.ts     tarjeta: fichas de lo borrado, ordenadas por gravedad
    panel.ts    detalle: cifras, avisos y campos agrupados por ubicación
    cuarentena.ts  respaldos del manifiesto, con Restaurar
  resources/  ExifTool empaquetado (lo rellena `npm run exiftool`)
scripts/  generación de iconos y descarga verificada de ExifTool
```

`mdclean-core` no conoce Tauri. Mañana sirve igual para una CLI.

## Requisitos

- Rust estable (MSVC) y Visual Studio Build Tools con el workload de C++
- Node.js 20+
- WebView2 (viene de serie en Windows 11)

## Desarrollo

```bash
npm install                 # CLI de Tauri
npm install --prefix app/ui # frontend
npm run tauri dev           # ventana con recarga en vivo
cargo test -p mdclean-core  # batería completa
npm run tauri build         # .exe + instalador NSIS
```

### ExifTool

Es opcional: sin él la aplicación funciona igual y los formatos sin motor
nativo se quedan sin tocar, avisando en la propia ventana.

```bash
npm run exiftool            # verifica el hash de scripts/exiftool.lock.json
npm run exiftool -- --confiar   # primera vez: acepta la descarga y lo anota
```

En desarrollo el ejecutable empaquetado no está donde estará instalado, así
que lo más cómodo es apuntarlo a mano:

```bash
MDCLEAN_EXIFTOOL=C:/ruta/exiftool.exe npm run tauri dev
```

### Medir

```bash
cargo test -p mdclean-core --release --test tanda -- --ignored --nocapture
```

600 archivos mezclados (docx, pdf, odt, xls) en una máquina de desarrollo:
**~380 archivos/s**, con respaldo, comprobación e intercambio atómico de cada
uno.

## Decisiones que no son obvias

**El respaldo va antes de la primera escritura, no antes de la primera
lectura.** Leer no destruye nada, así que el orden que de verdad importa es
que exista una copia recuperable antes de tocar el archivo. Eso permite leer
el original **una sola vez** —antes se leía tres: una para el hash, otra para
copiarlo a la cuarentena y otra para el motor— y tiene un efecto secundario
bueno: el respaldo queda byte a byte igual a *lo que se limpió*, no igual a
*lo que había en disco en otro momento*.

**Si el resultado es idéntico al original, no se escribe nada.** Ni respaldo,
ni temporal, ni intercambio. Un archivo que ya estaba limpio conserva sus
fechas porque nadie lo sustituye, y la cuarentena no se llena de copias de
archivos que nunca se tocaron: en una herramienta de privacidad, cada respaldo
es una copia más de los datos del usuario viviendo en otro sitio. Los flujos
alternos se purgan igual — esos no los ve ningún motor.

**La comprobación solo se ejecuta sobre bytes que hemos cambiado.** Existe
para cazar el daño que podríamos haber hecho nosotros. Pasarla sobre un
archivo que hemos devuelto intacto solo diría si el usuario tenía un archivo
roto, y eso no es motivo para darle un error por algo que no le hemos
cambiado.

**El temporal vive junto al original, no en `%TEMP%`.** El intercambio solo
es atómico dentro del mismo volumen.

**Los flujos alternos se borran después del intercambio.** `ReplaceFileW`
copia los flujos del archivo original al de reemplazo, así que borrarlos
antes no serviría de nada.

**Nunca se mata un proceso.** Si tienes un informe abierto en Word con
cambios sin guardar, cerrarte Word a la fuerza destruye tu trabajo: un daño
peor que dejar un archivo sin limpiar. La app nombra el programa, vigila, y
limpia sola en cuanto cierras.

**Los eventos hacia la interfaz se agrupan y se colapsan por archivo.** Con
500 archivos, mandar cada transición por IPC congela la ventana. El
amortiguador emite como mucho un lote cada 16 ms, y dentro del lote solo
viaja el último estado de cada archivo.

### OOXML

**Las partes que no se tocan se copian sin descomprimir.** `raw_copy_file_touch`
mueve los bytes ya comprimidos tal cual. En un .docx normal, el XML que de
verdad editamos es menos del 10 % del paquete; el resto no paga ni
descompresión ni recompresión.

**Quitar una parte obliga a descoser sus referencias.** Si desaparece
`docProps/core.xml` pero su `<Relationship>` sigue en `_rels/.rels`, Word
abre el archivo con un «contenido no legible». Por eso cada parte eliminada
se quita también del `.rels` que la apuntaba y del `[Content_Types].xml`. La
batería de pruebas valida esa consistencia en cada pasada.

**Un cambio registrado se anonimiza, no se borra.** El texto de una revisión
es contenido del documento. Pero `w:author` es obligatorio en el esquema, así
que se vacía en vez de quitarse: el dato se va y el archivo sigue siendo
válido. `w:date`, que sí es opcional, desaparece.

### PDF

**Guardar el PDF entero es la forma de perder las versiones anteriores.** Un
PDF editado por encima conserva, como actualizaciones incrementales, las
páginas tal como estaban antes: visibles con un editor hexadecimal, aunque el
lector muestre solo la última. Reescribir el archivo las deja en el camino.

**Los objetos que quedan colgando se borran, pero solo si nadie los apunta.**
Quitar la clave `/Metadata` deja el flujo XMP huérfano dentro del archivo con
todo su contenido. Antes de borrarlo se comprueba que ningún objeto
superviviente lo referencie: sin esa comprobación, un flujo compartido entre
un `/PieceInfo` y el contenido de una página se iría por delante y la página
saldría en blanco.

**En un comentario de formulario `/T` no es el autor.** En un `/Subtype
/Widget` es el nombre del campo, y quitarlo rompe el formulario. Solo se
quita en las anotaciones que no son campos.

**Un PDF cifrado se deja en paz.** Podríamos descifrarlo con contraseña vacía
y volver a guardarlo, pero entonces le quitaríamos su protección sin que
nadie lo haya pedido: un cambio más grave que el metadato.

**Y por eso un PDF que el motor no puede abrir no pasa a ExifTool.** ExifTool
escribe PDF por actualización incremental: marca los objetos viejos como
libres pero los deja en el archivo, así que el `/Info` original sigue siendo
recuperable. Decir «limpio» ahí sería mentir.

### OpenDocument

**`meta.xml` no se borra, se vacía.** El manifiesto lo declara y LibreOffice
lo espera; dejar el contenedor abierto y sin nada dentro quita el dato sin
tocar la estructura del paquete.

**`mimetype` se copia en crudo.** La norma exige que sea la primera entrada
del ZIP y que esté sin comprimir: es como un lector reconoce un ODF sin
descomprimir nada.

**Un `dc:creator` no siempre es un metadato.** Dentro de un
`<office:change-info>` o de un `<office:annotation>` es quien hizo el cambio;
en el cuerpo del texto puede ser un campo que el usuario insertó a propósito.
El bisturí de ODF decide por contexto y no por nombre de elemento.

### Office 97-2003

**Los sectores liberados no se vacían.** Quitar un flujo de un CFB lo marca
como libre en la tabla de asignación, pero los bytes siguen ahí: el autor
seguiría legible con un editor hexadecimal. Por eso cada flujo se sobrescribe
con ceros **antes** de quitarlo.

**El usuario de Excel y de PowerPoint se blanquea sin cambiar longitudes.**
`Workbook` y `Current User` llevan desplazamientos internos hacia sus propias
partes; cambiar el tamaño de un registro obligaría a recalcularlos todos.

**Lo que Word guarda en su tabla interna no se toca, y se dice.** La lista de
los últimos diez guardados —con nombre de usuario y ruta completa— y la tabla
de autores de los cambios registrados viven dentro del flujo `WordDocument`,
referenciadas por desplazamientos del FIB. Reescribir eso a ciegas es la mejor
forma de romper un documento, así que el informe avisa y recomienda guardarlo
como `.docx` en vez de dejar creer que quedó limpio.

### ExifTool

**Un proceso vivo por núcleo, hasta cuatro.** Arrancar ExifTool cuesta cerca
de un segundo: es un programa en Perl que compila el intérprete y carga sus
módulos en cada arranque. El modo `-stay_open` lo deja esperando argumentos en
su entrada estándar, y así el arranque se paga una vez por proceso y no una
vez por archivo.

**La salida de errores la lee un hilo aparte.** Si nadie vacía esa tubería y
se llena, ExifTool se queda bloqueado escribiendo y nosotros bloqueados
leyendo su salida estándar.

**La copia de trabajo se borra con `Drop`.** ExifTool necesita una ruta, no
bytes, así que hay un temporal en `%TEMP%` **con los metadatos dentro**. Si la
limpieza falla a mitad o el hilo entra en pánico, ese archivo no puede
quedarse ahí.

**Se baja del sitio del autor y se comprueba el hash.** No hay paquete de npm
oficial de ExifTool, y los que hay son reempaquetados de terceros —
exactamente lo que no quieres en la cadena de suministro de una herramienta de
privacidad. `scripts/exiftool.mjs` descarga, compara contra
`scripts/exiftool.lock.json` y se para si no cuadra.

### Interfaz

**La tarjeta enseña los campos, no el recuento.** «18 campos borrados» no le
dice nada a nadie; «Autor · GPS · Empresa» sí. Las fichas se ordenan por
gravedad —nombre y coordenadas antes que fechas, fechas antes que versiones
de Office— y las tres primeras caben en la tarjeta; el resto, en el panel.

**Los avisos del motor salen en ámbar y no se esconden.** Que un `.doc`
conserva su historial interno, o que un PDF lleva adjuntos sin tocar, es la
parte honesta del informe: va en el panel, encima de la lista de campos.

**`hidden` gana siempre.** Varias cajas de la interfaz llevan `display: flex`
en su clase, y esa regla pisa el `display: none` que el navegador aplica al
atributo. Sin un `[hidden] { display: none !important }` global, un diálogo
cerrado seguía pintado encima de la lista.

**El estado «restaurado» solo existe en la interfaz.** Rust nunca lo emite:
lo pone el botón Restaurar para que la tarjeta no diga «cancelado» de algo
que en realidad volvió a su original.

### Instalador

**Instalación por usuario, sin UAC.** La app escribe su cuarentena en
`%LOCALAPPDATA%` y se niega a reescribir archivos que estén dentro de
`Windows` o `Program Files`: pedir permisos de administrador para instalarla
sería pedir más de lo que necesita.
