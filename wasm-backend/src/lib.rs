use log::{error, info};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_logger::Config;
use web_sys::{Document, HtmlCanvasElement, window};
use wgpu::{Backends, InstanceDescriptor};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::Window;

#[cfg(target_arch = "wasm32")]
use winit::platform::web::WindowAttributesExtWebSys;

fn document() -> Document {
    window().unwrap().document().unwrap()
}

struct App {
    canvas: HtmlCanvasElement,
    window: Option<Arc<Window>>,
    state: Rc<RefCell<Option<RenderState>>>,
    gui: Rc<RefCell<Option<GuiState>>>,
}

struct RenderState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
}

struct GuiState {
    ctx: egui::Context,
    winit: egui_winit::State,
    renderer: egui_wgpu::Renderer,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        info!("Creating window...");

        let window = Arc::new(
            event_loop
                .create_window(Window::default_attributes().with_canvas(Some(self.canvas.clone())))
                .unwrap(),
        );

        self.window = Some(window.clone());

        let canvas = self.canvas.clone();
        let state_slot = self.state.clone();
        let gui_slot = self.gui.clone();

        wasm_bindgen_futures::spawn_local(async move {
            match init_wgpu(window, canvas).await {
                Ok((render_state, gui_state)) => {
                    info!("wgpu initialized successfully");
                    *state_slot.borrow_mut() = Some(render_state);
                    info!("egui initialized successfully");
                    *gui_slot.borrow_mut() = Some(gui_state);
                }
                Err(e) => error!("Failed to initialize wgpu: {}", e),
            }
        });
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        // Feed events to egui (only if gui is ready)
        if let Some(gui) = self.gui.borrow_mut().as_mut() {
            if let Some(window) = self.window.as_ref() {
                let _resp = gui.winit.on_window_event(window, &event);
            }
        }

        match event {
            WindowEvent::RedrawRequested => {
                let mut state_ref = self.state.borrow_mut();
                let mut gui_ref = self.gui.borrow_mut();
                if let (Some(state), Some(gui)) = (state_ref.as_mut(), gui_ref.as_mut()) {
                    self.render(state, gui);
                }
            }

            WindowEvent::CloseRequested => {
                event_loop.exit();
            }

            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

impl App {
    fn render(&self, state: &mut RenderState, gui: &mut GuiState) {
        let window = self.window.as_ref().unwrap();
        let size = window.inner_size();

        if size.width != state.config.width || size.height != state.config.height {
            state.config.width = size.width.max(1);
            state.config.height = size.height.max(1);
            state.surface.configure(&state.device, &state.config);
        }

        let frame = match state.surface.get_current_texture() {
            Ok(f) => f,
            Err(err) => {
                error!("Surface error: {err:?}, reconfiguring...");
                state.surface.configure(&state.device, &state.config);
                match state.surface.get_current_texture() {
                    Ok(f) => f,
                    Err(e) => {
                        error!("Failed retry: {e:?}");
                        return;
                    }
                }
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // 1) egui input
        let raw_input = gui.winit.take_egui_input(&window);

        // 2) egui frame
        let egui_ctx = &gui.ctx;
        egui_ctx.begin_pass(raw_input);

        // 3) Build UI
        egui::TopBottomPanel::top("top").show(egui_ctx, |ui| {
            ui.heading("Hello from egui on WebGPU");
        });
        egui::Window::new("Demo").show(egui_ctx, |ui| {
            ui.label("This is rendered via egui-wgpu");
            if ui.button("Click me").clicked() {
                info!("egui button clicked");
            }
        });

        // 4) End frame
        let full_output = egui_ctx.end_pass();
        let paint_jobs = egui_ctx.tessellate(full_output.shapes, egui_ctx.pixels_per_point());

        // 5) Platform output (cursor, copy, …)
        gui.winit
            .handle_platform_output(&window, full_output.platform_output);

        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [state.config.width, state.config.height],
            pixels_per_point: egui_ctx.pixels_per_point(),
        };

        // 6) Upload textures/buffers needed by egui
        {
            let mut encoder =
                state
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("egui-prep"),
                    });

            for (id, image_delta) in &full_output.textures_delta.set {
                gui.renderer
                    .update_texture(&state.device, &state.queue, *id, image_delta);
            }

            gui.renderer.update_buffers(
                &state.device,
                &state.queue,
                &mut encoder,
                &paint_jobs,
                &screen_desc,
            );

            state.queue.submit(Some(encoder.finish()));
        }

        // 7) Record render passes: clear then egui
        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("render-encoder"),
            });

        // Optional clear pass
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 1.0,
                            g: 0.2,
                            b: 0.2,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });

            let mut rpass = rpass.forget_lifetime();

            // egui render (encoder + view API)
            gui.renderer.render(&mut rpass, &paint_jobs, &screen_desc);
        }

        // 8) Free any textures egui is done with
        for id in &full_output.textures_delta.free {
            gui.renderer.free_texture(id);
        }

        state.queue.submit(Some(encoder.finish()));
        frame.present();
    }
}

async fn init_wgpu(
    window: Arc<Window>,
    _canvas: HtmlCanvasElement,
) -> Result<(RenderState, GuiState), String> {
    info!("Initializing wgpu...");

    let instance = wgpu::Instance::new(&InstanceDescriptor {
        backends: Backends::BROWSER_WEBGPU,
        ..Default::default()
    });

    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| format!("Surface error: {e:?}"))?;

    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
        })
        .await
        .ok()
        .ok_or("No WebGPU adapter found")?;

    info!("Adapter acquired");

    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
            label: Some("main-device"),
            ..Default::default()
        })
        .await
        .map_err(|e| format!("Device request failed: {e}"))?;

    info!("Device and queue created");

    let caps = surface.get_capabilities(&adapter);
    let format = caps
        .formats
        .iter()
        .find(|f| f.is_srgb())
        .copied()
        .unwrap_or(caps.formats[0]);

    info!("Surface format: {format:?}");

    let size = window.inner_size();
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: size.width.max(1),
        height: size.height.max(1),
        present_mode: wgpu::PresentMode::Fifo,
        alpha_mode: caps.alpha_modes[0],
        view_formats: vec![],
        desired_maximum_frame_latency: 2,
    };

    surface.configure(&device, &config);

    info!("Surface configured");
    info!("Initializing egui...");

    let ctx = egui::Context::default();

    // On wasm, keep clipboard None. You can wire a custom one later if you want.
    let winit = egui_winit::State::new(
        ctx.clone(),
        egui::ViewportId::ROOT,
        &window,
        None, // clipboard
        None, // viewport
        None, // theme override
    );

    // egui renderer uses the same surface format
    let renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);

    Ok((
        RenderState {
            surface,
            device,
            queue,
            config,
        },
        GuiState {
            ctx,
            winit,
            renderer,
        },
    ))
}

#[wasm_bindgen(start)]
pub async fn init() -> Result<(), JsValue> {
    console_error_panic_hook::set_once();
    wasm_logger::init(Config::default());

    let canvas = document()
        .query_selector("canvas")?
        .ok_or_else(|| JsValue::from_str("Canvas not found"))?
        .dyn_into::<HtmlCanvasElement>()?;

    info!("Initializing event loop...");

    let event_loop = EventLoop::new().unwrap();
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = App {
        canvas,
        window: None,
        state: Rc::new(RefCell::new(None)),
        gui: Rc::new(RefCell::new(None)),
    };

    event_loop.run_app(&mut app).unwrap();

    Ok(())
}
