'use strict';
const vscode = acquireVsCodeApi();
const obtener = nombre => document.getElementById(nombre);
const mensajes = obtener('mensajes');
let ocupado = false;
function mostrar(autor, texto) {
    const bloque = document.createElement('article');
    const titulo = document.createElement('strong');
    titulo.textContent = autor;
    const contenido = document.createElement('pre');
    // textContent evita ejecutar HTML o codigo devuelto por el modelo.
    contenido.textContent = texto;
    bloque.append(titulo, contenido); mensajes.append(bloque);
    bloque.scrollIntoView({ block: 'end' });
}
function cambiar_estado(valor) {
    ocupado = valor;
    for (const nombre of ['enviar', 'adjuntar', 'nuevo']) { obtener(nombre).disabled = valor; }
    obtener('cancelar').disabled = !valor;
    obtener('pregunta').disabled = valor;
}
function enviar() {
    const texto = obtener('pregunta').value.trim();
    if (!texto || ocupado) { return; }
    // Bloqueamos inmediatamente para no duplicar peticiones con dos clics.
    cambiar_estado(true);
    vscode.postMessage({ tipo: 'enviar', texto });
}
for (const nombre of ['contexto', 'adjuntar', 'nuevo', 'cancelar']) {
    obtener(nombre).addEventListener('click', () => vscode.postMessage({ tipo: nombre }));
}
obtener('enviar').addEventListener('click', enviar);
obtener('pregunta').addEventListener('keydown', evento => {
    if (evento.ctrlKey && evento.key === 'Enter') { enviar(); }
});
window.addEventListener('message', evento => {
    const mensaje = evento.data;
    if (mensaje.tipo === 'ocupado') {
        mostrar('Tu', mensaje.texto); obtener('pregunta').value = '';
        cambiar_estado(true); obtener('estado').textContent = 'Cora esta trabajando en tu computadora. Espera la respuesta.';
    }
    if (mensaje.tipo === 'respuesta' || mensaje.tipo === 'error') {
        mostrar(mensaje.tipo === 'error' ? 'Aviso' : 'Cora', mensaje.texto);
        cambiar_estado(false);
        obtener('estado').textContent = mensaje.aviso || 'Listo.';
        if (mensaje.tipo === 'respuesta') { obtener('adjunto').textContent = 'Sin codigo adjunto'; }
        obtener('pregunta').focus();
    }
    if (mensaje.tipo === 'adjunto') { obtener('adjunto').textContent = mensaje.texto; }
    if (mensaje.tipo === 'estado') { obtener('estado').textContent = mensaje.texto; }
    if (mensaje.tipo === 'limpiar') {
        mensajes.replaceChildren(); obtener('adjunto').textContent = 'Sin codigo adjunto';
        obtener('estado').textContent = 'Nueva conversacion. Se conserva contexto.md.';
    }
});
