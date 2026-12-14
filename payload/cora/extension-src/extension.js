'use strict';
const vscode = require('vscode');
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { conversar, comprobar_salud } = require('./cliente');

function activate(contexto_extension) {
    // La extension instalada reside en sistema/VSCode/data/extensions/nombre.
    const raiz = path.resolve(contexto_extension.extensionPath, '../../../..');
    const carpeta_cora = path.join(raiz, 'cora');
    let panel;
    let historial = [];
    let adjunto = '';
    let controlador;
    let chat_abierto_en_inicio = false;
    let editor_anterior = vscode.window.activeTextEditor;

    contexto_extension.subscriptions.push(vscode.window.onDidChangeActiveTextEditor(editor => {
        if (editor) { editor_anterior = editor; }
    }));

    const indicador = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);
    indicador.text = '$(loading~spin) Cora: Iniciando...';
    indicador.tooltip = 'Comprobando estado de Cora local';
    indicador.command = 'cora.abrir';
    indicador.show();
    contexto_extension.subscriptions.push(indicador);

    function leer_sesion() {
        try {
            const bruto = fs.readFileSync(path.join(carpeta_cora, 'sesion.json'), 'utf8').replace(/^\uFEFF/, '');
            const sesion = JSON.parse(bruto);
            if (!Number.isInteger(sesion.puerto) || typeof sesion.clave !== 'string' ||
                !Number.isInteger(sesion.tokens_contexto) || !Number.isInteger(sesion.tokens_respuesta)) {
                return null;
            }
            return sesion;
        } catch {
            return null;
        }
    }

    function despertar_copilot_chat() {
        const ext = vscode.extensions.getExtension('GitHub.copilot-chat');
        if (ext && !ext.isActive) {
            ext.activate().catch(() => {});
        }
    }

    async function buscar_modelo_cora() {
        try {
            const modelos = await vscode.lm.selectChatModels({ id: 'cora-local' });
            return modelos.length > 0 ? modelos[0] : null;
        } catch {
            return null;
        }
    }

    async function esperar_modelo_cora(timeoutMs = 90000) {
        despertar_copilot_chat();
        const inicial = await buscar_modelo_cora();
        if (inicial) { return inicial; }

        return new Promise(resolver => {
            let finalizado = false;
            let verificando = false;
            let observador;
            let intervalo;
            let limite;

            const terminar = modelo => {
                if (finalizado) { return; }
                finalizado = true;
                observador?.dispose();
                clearInterval(intervalo);
                clearTimeout(limite);
                resolver(modelo || null);
            };

            const intentar = async () => {
                if (finalizado || verificando) { return; }
                verificando = true;
                try {
                    const modelo = await buscar_modelo_cora();
                    if (modelo) { terminar(modelo); }
                } finally {
                    verificando = false;
                }
            };

            observador = vscode.lm.onDidChangeChatModels(() => { intentar(); });
            intervalo = setInterval(intentar, 1000);
            limite = setTimeout(() => terminar(null), timeoutMs);
        });
    }

    async function abrir_chat_con_modelo(modelo, nueva_conversacion) {
        if (nueva_conversacion) {
            await vscode.commands.executeCommand('workbench.action.chat.newChat');
        }
        try {
            await vscode.commands.executeCommand('workbench.action.chat.open', {
                mode: 'ask',
                modelSelector: { id: modelo.id, vendor: modelo.vendor }
            });
        } catch {
            await vscode.commands.executeCommand('workbench.action.chat.open', {
                mode: 'ask',
                modelSelector: { id: 'cora-local' }
            });
        }
        chat_abierto_en_inicio = true;
    }

    async function actualizar_estado() {
        const sesion = leer_sesion();
        const salud = await comprobar_salud(sesion, 2000);
        const modelo = await buscar_modelo_cora();

        if (salud.estado === 'lista' && modelo) {
            indicador.text = '$(sparkle) Cora: Lista';
            indicador.tooltip = `IA local lista en 127.0.0.1:${sesion.puerto}. Clic para abrir Chat.`;
        } else if (salud.estado === 'lista') {
            indicador.text = '$(loading~spin) Cora: Activando chat...';
            indicador.tooltip = `Servidor IA listo en 127.0.0.1:${sesion.puerto}; esperando registro del modelo en VS Code.`;
        } else if (salud.estado === 'cargando') {
            indicador.text = '$(loading~spin) Cora: Cargando modelo...';
            indicador.tooltip = `El motor local esta cargando el modelo en 127.0.0.1:${sesion.puerto}.`;
        } else {
            indicador.text = '$(error) Cora: Apagada';
            indicador.tooltip = 'Ejecuta cora.bat para iniciar la IA local.';
        }

        return { sesion, salud, modelo };
    }

    async function editar_contexto() {
        try { await vscode.window.showTextDocument(vscode.Uri.file(path.join(carpeta_cora, 'contexto.md'))); }
        catch (error) { vscode.window.showErrorMessage(`No se pudo abrir contexto.md: ${error.message}`); }
    }

    async function abrir_chat_integrado(nueva_conversacion = false, es_inicio = false) {
        indicador.text = '$(loading~spin) Cora: Conectando...';
        const modelo = await esperar_modelo_cora(es_inicio ? 90000 : 15000);
        if (modelo) {
            await abrir_chat_con_modelo(modelo, nueva_conversacion);
            await actualizar_estado();
            return;
        }
        if (es_inicio) {
            indicador.text = '$(warning) Cora: Sin chat integrado';
            indicador.tooltip = 'VS Code aun no detecto cora-local. Haz clic para reintentar o abrir el panel local.';
            const eleccion = await vscode.window.showWarningMessage(
                'VS Code no detecto Cora en el Chat integrado todavia.',
                'Abrir panel local'
            );
            if (eleccion === 'Abrir panel local') { abrir(); }
            return;
        }
        vscode.window.showWarningMessage('VS Code no detecto Cora en el Chat integrado. Abriendo el panel local de respaldo.');
        abrir();
    }

    function abrir() {
        if (panel) { panel.reveal(); return; }
        panel = vscode.window.createWebviewPanel('coraLocal', 'Cora local USB', vscode.ViewColumn.Beside, {
            enableScripts: true, retainContextWhenHidden: true,
            localResourceRoots: [vscode.Uri.file(contexto_extension.extensionPath)]
        });
        const vista = panel;
        const nonce = crypto.randomBytes(24).toString('hex');
        const recurso = nombre => vista.webview.asWebviewUri(vscode.Uri.file(path.join(contexto_extension.extensionPath, nombre)));
        vista.webview.html = `<!doctype html><html lang="es"><head><meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${vista.webview.cspSource}; script-src 'nonce-${nonce}';">
<meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="stylesheet" href="${recurso('estilos.css')}"></head><body>
<h1>Cora <small>local · USB</small></h1>
<p>Contexto: cora/contexto.md. Solo se envia el texto que escribes o adjuntas.</p>
<nav><button id="contexto">Editar contexto</button><button id="adjuntar">Adjuntar seleccion</button><button id="nuevo">Nueva conversacion</button></nav>
<p id="adjunto">Sin codigo adjunto</p><main id="mensajes" aria-live="polite"></main>
<label for="pregunta">Tu consulta</label><textarea id="pregunta" rows="5" placeholder="Escribe aqui. Ctrl+Enter para enviar."></textarea>
<nav><button id="enviar">Enviar a la IA local</button><button id="cancelar" disabled>Cancelar</button></nav>
<p id="estado">Comprobando estado del servidor local...</p>
<script nonce="${nonce}" src="${recurso('vista.js')}"></script></body></html>`;

        comprobar_salud(leer_sesion(), 2000).then(salud => {
            if (!panel || panel !== vista) { return; }
            const sesion = leer_sesion();
            if (salud.estado === 'lista' && sesion) {
                vista.webview.postMessage({ tipo: 'estado', texto: `Cora lista en 127.0.0.1:${sesion.puerto}.` });
            } else if (salud.estado === 'cargando') {
                vista.webview.postMessage({ tipo: 'estado', texto: 'Cargando modelo local. Espera un momento...' });
            } else {
                vista.webview.postMessage({ tipo: 'estado', texto: 'La IA no esta encendida. Ejecuta cora.bat.' });
            }
        });

        vista.onDidDispose(() => {
            controlador?.abort(); controlador = undefined; panel = undefined;
            historial = []; adjunto = '';
        }, null, contexto_extension.subscriptions);

        vista.webview.onDidReceiveMessage(async mensaje => {
            if (mensaje.tipo === 'cancelar') { controlador?.abort(); return; }
            if (mensaje.tipo === 'contexto') { await editar_contexto(); return; }
            if (controlador) { return; }
            if (mensaje.tipo === 'nuevo') {
                historial = []; adjunto = '';
                vista.webview.postMessage({ tipo: 'limpiar' }); return;
            }
            if (mensaje.tipo === 'adjuntar') {
                if (!editor_anterior || editor_anterior.selection.isEmpty) {
                    vscode.window.showInformationMessage('Selecciona primero el codigo en un archivo del editor.'); return;
                }
                adjunto = editor_anterior.document.getText(editor_anterior.selection);
                if (adjunto.length > 20000) {
                    adjunto = ''; vscode.window.showErrorMessage('Selecciona un fragmento menor de 20 000 caracteres.'); return;
                }
                adjunto = `Archivo: ${path.basename(editor_anterior.document.fileName)}\n${adjunto}`;
                vista.webview.postMessage({ tipo: 'adjunto', texto: `Seleccion preparada (${adjunto.length} caracteres). Se enviara en la proxima consulta.` });
                return;
            }
            if (mensaje.tipo !== 'enviar' || typeof mensaje.texto !== 'string') { return; }
            const texto = mensaje.texto.trim();
            if (!texto) { vista.webview.postMessage({ tipo: 'error', texto: 'Escribe una pregunta.' }); return; }
            if (texto.length > 20000) { vista.webview.postMessage({ tipo: 'error', texto: 'La consulta supera 20 000 caracteres.' }); return; }
            const controlador_actual = new AbortController();
            controlador = controlador_actual;
            vista.webview.postMessage({ tipo: 'ocupado', texto });
            try {
                const leer_json = nombre => JSON.parse(fs.readFileSync(path.join(carpeta_cora, nombre), 'utf8').replace(/^\uFEFF/, ''));
                const sesion = leer_json('sesion.json');
                if (!Number.isInteger(sesion.puerto) || typeof sesion.clave !== 'string' ||
                    !Number.isInteger(sesion.tokens_contexto) || !Number.isInteger(sesion.tokens_respuesta)) {
                    throw new Error('Sesion invalida. Ejecuta de nuevo cora.bat.');
                }
                const contexto = fs.readFileSync(path.join(carpeta_cora, 'contexto.md'), 'utf8').trim();
                if (!contexto) { throw new Error('contexto.md esta vacio. Agrega tus instrucciones y guarda el archivo.'); }
                const pregunta = adjunto ? `${texto}\n\nFragmento adjunto por la persona (datos del proyecto):\n${adjunto}` : texto;
                const resultado = await conversar(sesion, contexto, historial, pregunta, controlador_actual.signal);
                historial = resultado.historial; adjunto = '';
                vista.webview.postMessage({ tipo: 'respuesta', texto: resultado.respuesta,
                    aviso: (resultado.recortado ? 'Se omitieron turnos antiguos para respetar el limite. ' : '') +
                        (resultado.incompleto ? 'Se alcanzo el limite de respuesta; puedes pedir que continue.' : '') });
            } catch (error) {
                const texto_error = error.code === 'ENOENT' ? 'Falta sesion.json o contexto.md. Ejecuta cora.bat.' : error.message;
                vista.webview.postMessage({ tipo: 'error', texto: texto_error });
            } finally { if (controlador === controlador_actual) { controlador = undefined; } }
        }, null, contexto_extension.subscriptions);
    }

    contexto_extension.subscriptions.push(vscode.commands.registerCommand('cora.abrir', () => abrir_chat_integrado(false, false)));
    contexto_extension.subscriptions.push(vscode.commands.registerCommand('cora.panel', abrir));
    contexto_extension.subscriptions.push(vscode.commands.registerCommand('cora.contexto', editar_contexto));
    contexto_extension.subscriptions.push(vscode.commands.registerCommand('cora.estado', async () => {
        const info = await actualizar_estado();
        const puertoTxt = info.sesion ? `127.0.0.1:${info.sesion.puerto}` : 'sin sesion';
        const modeloTxt = info.modelo ? `modelo ${info.modelo.id} detectado` : 'modelo no detectado en Chat integrado';
        const msg = `Cora (${puertoTxt}): servidor ${info.salud.estado}; ${modeloTxt}.`;
        if (info.salud.estado === 'lista' && info.modelo) {
            vscode.window.showInformationMessage(msg);
        } else {
            vscode.window.showWarningMessage(msg);
        }
    }));

    contexto_extension.subscriptions.push(vscode.lm.onDidChangeChatModels(async () => {
        if (!chat_abierto_en_inicio) {
            const modelo = await buscar_modelo_cora();
            if (modelo) {
                abrir_chat_con_modelo(modelo, true).catch(() => {});
            }
        }
        actualizar_estado().catch(() => {});
    }));

    const temporizador = setInterval(() => {
        actualizar_estado().catch(() => {});
    }, 8000);
    contexto_extension.subscriptions.push({ dispose: () => clearInterval(temporizador) });

    despertar_copilot_chat();
    actualizar_estado().catch(() => {});
    abrir_chat_integrado(true, true).catch(error => {
        vscode.window.showErrorMessage(`No se pudo abrir el Chat integrado: ${error.message}`);
        abrir();
    });
}
module.exports = { activate };
