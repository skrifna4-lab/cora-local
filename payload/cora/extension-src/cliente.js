'use strict';
const http = require('http');

// Solo aceptamos loopback; este cliente no puede redirigir consultas a Internet.
function solicitar(sesion, ruta, datos, senal) {
    return new Promise((resolver, rechazar) => {
        const cuerpo = datos === undefined ? undefined : JSON.stringify(datos);
        const peticion = http.request({
            hostname: '127.0.0.1', port: sesion.puerto, path: ruta,
            method: cuerpo === undefined ? 'GET' : 'POST', signal: senal,
            headers: {
                Authorization: `Bearer ${sesion.clave}`,
                'Content-Type': 'application/json',
                ...(cuerpo === undefined ? {} : { 'Content-Length': Buffer.byteLength(cuerpo) })
            }
        }, respuesta => {
            let texto = '';
            respuesta.setEncoding('utf8');
            respuesta.on('data', parte => { texto += parte; });
            respuesta.on('error', rechazar);
            respuesta.on('end', () => {
                let resultado;
                try { resultado = JSON.parse(texto); }
                catch { rechazar(new Error('El servidor no devolvio JSON valido.')); return; }
                if (respuesta.statusCode !== 200) {
                    const detalle = resultado.error?.message || resultado.error || resultado.message || '';
                    rechazar(new Error(`Servidor HTTP ${respuesta.statusCode}: ${String(detalle).slice(0, 500)}`));
                } else { resolver(resultado); }
            });
        });
        peticion.setTimeout(300000, () => peticion.destroy(new Error('La IA tardo mas de cinco minutos. Revisa su ventana.')));
        peticion.on('error', error => {
            if (error.code === 'ECONNREFUSED') { rechazar(new Error('La IA no esta encendida. Inicia cora.bat y espera a que el modelo cargue.')); }
            else if (error.name === 'AbortError') { rechazar(new Error('Consulta cancelada.')); }
            else { rechazar(error); }
        });
        peticion.end(cuerpo);
    });
}

async function contar_tokens(sesion, mensajes, senal) {
    // Usamos la plantilla y el tokenizador del modelo, no una estimacion por letras.
    const plantilla = await solicitar(sesion, '/apply-template', { messages: mensajes }, senal);
    if (typeof plantilla.prompt !== 'string') { throw new Error('El motor no devolvio la plantilla. Actualiza llama.cpp.'); }
    const resultado = await solicitar(sesion, '/tokenize', {
        content: plantilla.prompt, add_special: false, parse_special: true
    }, senal);
    if (!Array.isArray(resultado.tokens)) { throw new Error('El motor no devolvio los tokens.'); }
    return resultado.tokens.length;
}

async function conversar(sesion, contexto, historial, pregunta, senal) {
    const anteriores = [...historial];
    const limite = sesion.tokens_contexto - sesion.tokens_respuesta - 64;
    let mensajes;
    let cantidad;
    while (true) {
        mensajes = [{ role: 'system', content: contexto }, ...anteriores, { role: 'user', content: pregunta }];
        cantidad = await contar_tokens(sesion, mensajes, senal);
        if (cantidad <= limite) { break; }
        // Quitamos turnos completos para conservar una conversacion valida.
        if (anteriores.length < 2) {
            throw new Error(`Contexto y pregunta ocupan ${cantidad} tokens; caben ${limite}. Reduce contexto.md o el codigo adjunto.`);
        }
        anteriores.splice(0, 2);
    }
    const resultado = await solicitar(sesion, '/v1/chat/completions', {
        model: 'cora-local', messages: mensajes, temperature: 0.2,
        max_tokens: sesion.tokens_respuesta, stream: false
    }, senal);
    const respuesta = resultado.choices?.[0]?.message?.content;
    if (typeof respuesta !== 'string' || !respuesta.trim()) { throw new Error('La IA devolvio una respuesta vacia.'); }
    return {
        respuesta,
        recortado: anteriores.length < historial.length,
        incompleto: resultado.choices[0].finish_reason === 'length',
        historial: [...anteriores, { role: 'user', content: pregunta }, { role: 'assistant', content: respuesta }]
    };
}
function comprobar_salud(sesion, espera_ms = 2500) {
    return new Promise(resolver => {
        if (!sesion || !Number.isInteger(sesion.puerto) || typeof sesion.clave !== 'string') {
            resolver({ estado: 'desconectada', detalle: 'Sesion invalida o inexistente.' });
            return;
        }
        let resuelto = false;
        const finalizar = resultado => {
            if (resuelto) { return; }
            resuelto = true;
            resolver(resultado);
        };
        const peticion = http.request({
            hostname: '127.0.0.1',
            port: sesion.puerto,
            path: '/health',
            method: 'GET',
            headers: { Authorization: `Bearer ${sesion.clave}` }
        }, respuesta => {
            respuesta.resume();
            respuesta.on('end', () => {
                if (respuesta.statusCode === 200) {
                    finalizar({ estado: 'lista', codigo: 200 });
                } else if (respuesta.statusCode === 503) {
                    finalizar({ estado: 'cargando', codigo: 503 });
                } else {
                    finalizar({ estado: 'desconectada', codigo: respuesta.statusCode, detalle: `HTTP ${respuesta.statusCode}` });
                }
            });
            respuesta.on('error', error => finalizar({ estado: 'desconectada', detalle: error.message }));
        });
        peticion.setTimeout(espera_ms, () => {
            peticion.destroy();
            finalizar({ estado: 'desconectada', detalle: 'Tiempo de espera agotado al consultar /health.' });
        });
        peticion.on('error', error => finalizar({ estado: 'desconectada', detalle: error.message }));
        peticion.end();
    });
}

module.exports = { solicitar, conversar, contar_tokens, comprobar_salud };
