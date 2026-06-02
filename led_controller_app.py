#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Framework Laptop 16 LED Matrix Windows 11 Controller
Supports synchronization of two modules, all-on mode, system audio waveform, random star mode, adjustable brightness, and includes a Mock emulator.
"""

import sys
import os

# Solve Windows terminal encoding issues
if sys.platform.startswith('win'):
    try:
        sys.stdout.reconfigure(encoding='utf-8')
        sys.stderr.reconfigure(encoding='utf-8')
    except AttributeError:
        pass
import time
import math
import random
import struct
import threading
import json
import numpy as np
import tkinter as tk
from PIL import Image, ImageDraw

# Configuration file path
CONFIG_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "matrix_config.json")

def load_config():
    try:
        if os.path.exists(CONFIG_FILE):
            with open(CONFIG_FILE, 'r', encoding='utf-8') as f:
                return json.load(f)
    except Exception as e:
        print(f"Failed to load configuration file: {e}")
    return {}

def save_config(config):
    try:
        with open(CONFIG_FILE, 'w', encoding='utf-8') as f:
            json.dump(config, f, indent=4, ensure_ascii=False)
    except Exception as e:
        print(f"Failed to save configuration file: {e}")

# Import serial port and system tray packages
import serial
import serial.tools.list_ports
import pystray
from pystray import MenuItem as item

# Try importing audio packages (WASAPI Loopback)
try:
    import pyaudiowpatch as pyaudio
except ImportError:
    pyaudio = None

# ==============================================================================
# 1. Bit packing algorithm (for CMD 0x06 DrawBW)
# ==============================================================================
def pack_grid(grid):
    """
    Pack 9x34 boolean grid (2D list) into 39 bytes (312 bits) byte string.
    Grid order: row y is 0-8, col x is 0-33.
    Packing rule: Align with physical vertical 9-width x 34-height LED layout, use (i = y + 9 * x) for vertical LSB-first bit mapping.
    """
    data = bytearray(39)
    for y in range(9):
        for x in range(34):
            if grid[y][x]:
                bit_idx = y + 9 * x
                byte_idx = bit_idx // 8
                bit_pos = bit_idx % 8
                data[byte_idx] |= (1 << bit_pos)
    return bytes(data)

# ==============================================================================
# 2. GUI Simulation and Main Window
# ==============================================================================
class MockMatrixWindow:
    def __init__(self, controller, engine, title="Framework 16 LED Matrix Test"):
        self.controller = controller
        self.engine = engine
        self.root = tk.Tk()
        self.root.title(title)
        self.root.configure(bg="#121214")
        self.root.geometry("1050x680")  # Adjust window size to perfectly accommodate all components and calibration buttons
        self.root.resizable(True, True)
        
        # Use Grid layout, main container divided into three columns
        self.root.columnconfigure(0, weight=0, minsize=320)  # Left column 1 (Preview & Alignment Calibration)
        self.root.columnconfigure(1, weight=1, minsize=320)  # Middle column 2 (Mode & Brightness)
        self.root.columnconfigure(2, weight=1, minsize=320)  # Right column 3 (Parameters & Quick Actions)
        self.root.rowconfigure(0, weight=1)
        
        # --- Left Column: Panel real-time preview & connection calibration ---
        left_frame = tk.Frame(self.root, bg="#121214")
        left_frame.grid(row=0, column=0, sticky="nsew", padx=15, pady=15)
        
        # --- Middle Column: Operation mode selection & brightness adjustment ---
        middle_frame = tk.Frame(self.root, bg="#1C1C1E", padx=15, pady=15)
        middle_frame.grid(row=0, column=1, sticky="nsew", padx=10, pady=15)
        
        # --- Right Column: Corresponding features & quick actions ---
        right_frame = tk.Frame(self.root, bg="#1C1C1E", padx=15, pady=15)
        right_frame.grid(row=0, column=2, sticky="nsew", padx=(10, 15), pady=15)
        
        # 1. Dual matrix emulator placed in left column (scaled down to a compact 50% size)
        self.canvas_width = 9 * 6 + 10    # Width reduced from 133px to 64px
        self.canvas_height = 34 * 6 + 10  # Height reduced from 458px to 214px
        
        # Create a side-by-side sub-frame to hold two canvases
        canvases_subframe = tk.Frame(left_frame, bg="#121214")
        canvases_subframe.pack()
        
        # --- Left Panel Canvas ---
        left_panel_container = tk.Frame(canvases_subframe, bg="#121214")
        left_panel_container.pack(side="left", padx=10)
        
        self.left_title = tk.Label(left_panel_container, text="Left Panel", font=("Segoe UI", 9, "bold"), bg="#121214", fg="#8E8E93")
        self.left_title.pack(pady=(0, 5))
        
        self.left_canvas = tk.Canvas(
            left_panel_container, 
            width=self.canvas_width, 
            height=self.canvas_height, 
            bg="#0A0A0B", 
            highlightthickness=1, 
            highlightbackground="#2C2C2E"
        )
        self.left_canvas.pack()
        
        # --- Right Panel Canvas ---
        right_panel_container = tk.Frame(canvases_subframe, bg="#121214")
        right_panel_container.pack(side="left", padx=10)
        
        self.right_title = tk.Label(right_panel_container, text="Right Panel", font=("Segoe UI", 9, "bold"), bg="#121214", fg="#8E8E93")
        self.right_title.pack(pady=(0, 5))
        
        self.right_canvas = tk.Canvas(
            right_panel_container, 
            width=self.canvas_width, 
            height=self.canvas_height, 
            bg="#0A0A0B", 
            highlightthickness=1, 
            highlightbackground="#2C2C2E"
        )
        self.right_canvas.pack()
        
        # Create refined circle LED elements (half size, spacing 6px, dot size 4px)
        self.left_led_ovals = []
        for y in range(9):
            row_ovals = []
            for x in range(34):
                px = y * 6 + 5
                py = x * 6 + 5
                oval = self.left_canvas.create_oval(px, py, px + 4, py + 4, fill="#1F1F1F", outline="#2F2F2F")
                row_ovals.append(oval)
            self.left_led_ovals.append(row_ovals)
            
        self.right_led_ovals = []
        for y in range(9):
            row_ovals = []
            for x in range(34):
                px = y * 6 + 5
                py = x * 6 + 5
                oval = self.right_canvas.create_oval(px, py, px + 4, py + 4, fill="#1F1F1F", outline="#2F2F2F")
                row_ovals.append(oval)
            self.right_led_ovals.append(row_ovals)
            
        self.brightness = 1.0  # 0.0 ~ 1.0 scaling
        self.left_grid_buffer = None
        self.right_grid_buffer = None
        self.last_drawn_left_grid = [[None] * 34 for _ in range(9)]
        self.last_drawn_right_grid = [[None] * 34 for _ in range(9)]
        self.last_drawn_color = None

        # --- [NEW] Pause panel preview checkbox ---
        config = load_config()
        self.preview_paused = config.get("preview_paused", False)
        self.pause_preview_var = tk.BooleanVar(value=self.preview_paused)
        
        def on_pause_preview_toggle():
            self.preview_paused = self.pause_preview_var.get()
            if self.preview_paused:
                # Immediately set all LED components on the canvas to the off state color, giving intuitive visual feedback
                for y in range(9):
                    for x in range(34):
                        self.left_canvas.itemconfig(self.left_led_ovals[y][x], fill="#1F1F1F", outline="#2F2F2F")
                        self.right_canvas.itemconfig(self.right_led_ovals[y][x], fill="#1F1F1F", outline="#2F2F2F")
                self.left_canvas.update_idletasks()
                self.right_canvas.update_idletasks()
                
                # Reset cache
                self.last_drawn_left_grid = [[None] * 34 for _ in range(9)]
                self.last_drawn_right_grid = [[None] * 34 for _ in range(9)]
                self.last_drawn_color = None
            try:
                cfg = load_config()
                cfg["preview_paused"] = self.preview_paused
                save_config(cfg)
            except Exception as e:
                print(f"Failed to save preview_paused to config: {e}")
                
        self.pause_preview_check = tk.Checkbutton(
            left_frame,
            text="Pause Panel Preview (Save System Resources)",
            variable=self.pause_preview_var,
            command=on_pause_preview_toggle,
            bg="#121214",
            fg="#FF9F0A",
            selectcolor="#121214",
            activebackground="#121214",
            activeforeground="#FFB03B",
            font=("Segoe UI", 9, "bold")
        )
        self.pause_preview_check.pack(anchor="w", padx=15, pady=(8, 4))
        
        # --- Unified Device Status & Calibration Card ---
        self.calib_card = tk.Frame(left_frame, bg="#1C1C1E", bd=0, relief="flat", padx=12, pady=12)
        self.calib_card.pack(fill="x", padx=15, pady=8)
        
        # Upper part: Device status bar (Status & Rescan side-by-side)
        status_row = tk.Frame(self.calib_card, bg="#1C1C1E")
        status_row.pack(fill="x", pady=(0, 8))
        
        status_sub_container = tk.Frame(status_row, bg="#1C1C1E")
        status_sub_container.pack(side="left", fill="x", expand=True)
        
        self.status_dot = tk.Label(status_sub_container, text="●", font=("Segoe UI", 12), bg="#1C1C1E", fg="#FF9F0A")
        self.status_dot.pack(side="left")
        
        self.status_label = tk.Label(
            status_sub_container, 
            text="Emulator Mode (No Hardware Detected)", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#FFFFFF"
        )
        self.status_label.pack(side="left", padx=5)
        
        def on_rescan():
            self.controller.connect()
            self.update_status_display()
            if self.engine.mode == "All On":
                self.engine._send_all_on()
                
        self.rescan_btn = tk.Button(
            status_row, 
            text="Rescan", 
            font=("Segoe UI", 8, "bold"), 
            bg="#3A3A3C", 
            fg="#FFFFFF", 
            activebackground="#4A4A4C", 
            activeforeground="#FFFFFF", 
            relief="flat", 
            bd=0, 
            padx=10,
            pady=4,
            command=on_rescan
        )
        self.rescan_btn.pack(side="right")
        self.bind_hover(self.rescan_btn, "#3A3A3C", "#4A4A4C")
        
        # Separator
        separator = tk.Frame(self.calib_card, bg="#2C2C2E", height=1)
        separator.pack(fill="x", pady=(2, 8))
        
        # Lower part: Alignment & Calibration area
        calib_title = tk.Label(
            self.calib_card, 
            text="Left & Right Panel Alignment & Calibration", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        calib_title.pack(anchor="w", pady=(0, 6))
        
        # Create alignment test button area (vertical stack, buttons enlarged and widened for better click experience)
        self.flash_left_btn = tk.Button(
            self.calib_card,
            text="⚡ Flash Test Left Panel",
            font=("Segoe UI", 9, "bold"),
            bg="#FF9F0A",
            fg="#000000",
            activebackground="#FFB03B",
            activeforeground="#000000",
            relief="flat",
            bd=0,
            pady=8,
            command=lambda: self.controller.flash_panel("Left")
        )
        self.flash_left_btn.pack(fill="x", pady=(2, 4))
        self.bind_hover(self.flash_left_btn, "#FF9F0A", "#FFB03B")
        
        self.flash_right_btn = tk.Button(
            self.calib_card,
            text="⚡ Flash Test Right Panel",
            font=("Segoe UI", 9, "bold"),
            bg="#00D2FF",
            fg="#000000",
            activebackground="#33E0FF",
            activeforeground="#000000",
            relief="flat",
            bd=0,
            pady=8,
            command=lambda: self.controller.flash_panel("Right")
        )
        self.flash_right_btn.pack(fill="x", pady=(2, 6))
        self.bind_hover(self.flash_right_btn, "#00D2FF", "#33E0FF")
        
        # Create setting and swap action area (dynamic updates)
        self.calib_action_frame = tk.Frame(self.calib_card, bg="#1C1C1E")
        self.calib_action_frame.pack(fill="x", pady=(8, 0))

        # Audio Device Section
        self.audiodevice_frame = tk.Frame(left_frame, bg="#1C1C1E", bd=0, relief="flat", padx=12, pady=12)
        
        self.audiodevice_title = tk.Label(
            self.audiodevice_frame, 
            text="Audio Input Device:", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.audiodevice_title.pack(anchor="w", pady=(0, 2))
        
        self.audiodevice_name_lbl = tk.Label(
            self.audiodevice_frame, 
            text="🔊 Detecting...", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#00D2FF",
            justify="left",
            wraplength=280
        )
        self.audiodevice_name_lbl.pack(anchor="w", pady=(0, 6))
        
        def on_rescan_audio():
            self.audiodevice_name_lbl.config(text="🔊 Scanning...", fg="#FF9F0A")
            self.audiodevice_frame.update_idletasks()
            self.engine.rescan_audio_devices()
            self.update_audio_device_label()
            
        self.rescan_audio_btn = tk.Button(
            self.audiodevice_frame, 
            text="🔄 Rescan Audio Devices", 
            font=("Segoe UI", 9, "bold"), 
            bg="#3A3A3C", 
            fg="#FFFFFF", 
            activebackground="#4A4A4C", 
            activeforeground="#FFFFFF", 
            relief="flat", 
            bd=0, 
            pady=8,
            command=on_rescan_audio
        )
        self.rescan_audio_btn.pack(fill="x", pady=4)
        self.bind_hover(self.rescan_audio_btn, "#3A3A3C", "#4A4A4C")

        # --- Middle Column Element Layout ---
        # Title placed in middle column
        title_label = tk.Label(
            middle_frame, 
            text="Framework 16 LED Matrix Test", 
            font=("Segoe UI", 12, "bold"), 
            bg="#1C1C1E", 
            fg="#FFFFFF"
        )
        title_label.pack(anchor="w", pady=(10, 2))
        
        subtitle_label = tk.Label(
            middle_frame, 
            text="Framework Laptop 16 LED Matrix Sync", 
            font=("Segoe UI", 8), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        subtitle_label.pack(anchor="w", pady=(0, 15))

        mode_label = tk.Label(
            middle_frame, 
            text="Select Operation Mode", 
            font=("Segoe UI", 10, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        mode_label.pack(anchor="w", pady=(5, 5))
        
        mode_frame = tk.Frame(middle_frame, bg="#1C1C1E")
        mode_frame.pack(fill="x", pady=5)
        
        self.mode_buttons = {}
        modes = [
            ("All On", "All On Mode"),
            ("System Status", "System Monitor"),
            ("Vertical Spectrum", "Classic Spectrum"),
            ("Horizontal Waveform", "Mirror Wave"),
            ("Twinkling Stars", "Stars"),
            ("Off", "All Off")
        ]
        
        for mode_id, mode_title in modes:
            def create_click_handler(m_id):
                return lambda: self.engine.set_mode(m_id)
                
            btn = tk.Button(
                mode_frame,
                text=mode_title,
                font=("Segoe UI", 9, "bold"),
                bg="#2C2C2E",
                fg="#FFFFFF",
                activebackground="#3A3A3C",
                activeforeground="#FFFFFF",
                relief="flat",
                bd=0,
                pady=10,
                command=create_click_handler(mode_id)
            )
            btn.pack(fill="x", pady=4)
            self.mode_buttons[mode_id] = btn
            self.bind_mode_button_hover(mode_id, btn)

        # Reserved space for future expansion modes
        placeholder_frame = tk.Frame(middle_frame, bg="#1C1C1E", height=70)
        placeholder_frame.pack(fill="x", pady=10)
        placeholder_frame.pack_propagate(False) # Lock height
        
        placeholder_label = tk.Label(
            placeholder_frame,
            text="[ Reserved for Future Expansion ]",
            font=("Segoe UI", 9, "italic"),
            bg="#1C1C1E",
            fg="#48484A"
        )
        placeholder_label.pack(expand=True)

        # Brightness adjustment moved to bottom of middle column
        brightness_frame = tk.Frame(middle_frame, bg="#1C1C1E")
        brightness_frame.pack(fill="x", side="bottom", pady=(10, 10))
        
        self.brightness_label = tk.Label(
            brightness_frame, 
            text="Global Brightness: 50% (128)", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.brightness_label.pack(anchor="w")
        
        def on_brightness_slide(val):
            val_percent = int(val)
            val_raw = int(val_percent * 255 / 100)
            self.engine.set_brightness(val_raw)
            self.brightness_label.config(text=f"Global Brightness: {val_percent}% ({val_raw})")
            
        self.brightness_scale = tk.Scale(
            brightness_frame,
            from_=5,
            to=100,
            resolution=5,
            orient="horizontal",
            bg="#1C1C1E",
            troughcolor="#2C2C2E",
            activebackground="#00D2FF",
            highlightthickness=0,
            bd=0,
            showvalue=False,
            command=on_brightness_slide
        )
        self.brightness_scale.set(int(round(self.engine.brightness * 100 / 255)))
        self.brightness_scale.pack(fill="x", pady=(5, 0))

        # --- Right Column Element Layout ---
        # Title and Fallback
        self.dynamic_label = tk.Label(
            right_frame,
            text="Mode Configuration",
            font=("Segoe UI", 10, "bold"),
            bg="#1C1C1E",
            fg="#8E8E93"
        )
        self.dynamic_label.pack(anchor="w", pady=(10, 5))
        
        self.no_params_label = tk.Label(
            right_frame,
            text="No extra parameters for this mode",
            font=("Segoe UI", 9, "italic"),
            bg="#1C1C1E",
            fg="#636366"
        )
        self.no_params_label.pack(anchor="w", pady=10)

        # Star Density
        self.density_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.density_title = tk.Label(
            self.density_frame, 
            text="Star Density: 10%", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.density_title.pack(anchor="w")
        
        def on_density_slide(val):
            val_percent = int(val)
            density_float = val_percent / 100.0
            self.engine.set_density(density_float)
            self.density_title.config(text=f"Star Density: {val_percent}%")
            
        self.density_scale = tk.Scale(
            self.density_frame,
            from_=5,
            to=20,
            resolution=5,
            orient="horizontal",
            bg="#1C1C1E",
            troughcolor="#2C2C2E",
            activebackground="#00D2FF",
            highlightthickness=0,
            bd=0,
            showvalue=False,
            command=on_density_slide
        )
        self.density_scale.set(int(self.engine.star_density * 100))
        self.density_scale.pack(fill="x", pady=(5, 0))
        
        # Noise Gate
        self.noisegate_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.noisegate_title = tk.Label(
            self.noisegate_frame, 
            text=f"Noise Gate：{int(self.engine.noise_gate * 100)}%", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.noisegate_title.pack(anchor="w")
        
        def on_noisegate_slide(val):
            val_percent = int(val)
            self.engine.set_noise_gate(val_percent / 100.0)
            self.noisegate_title.config(text=f"Noise Gate：{val_percent}%")
            
        self.noisegate_scale = tk.Scale(
            self.noisegate_frame,
            from_=0,
            to=30,
            resolution=1,
            orient="horizontal",
            bg="#1C1C1E",
            troughcolor="#2C2C2E",
            activebackground="#00D2FF",
            highlightthickness=0,
            bd=0,
            showvalue=False,
            command=on_noisegate_slide
        )
        self.noisegate_scale.set(int(self.engine.noise_gate * 100))
        self.noisegate_scale.pack(fill="x", pady=(5, 0))
        
        # Waveform Gain and AGC
        self.wavegain_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        # AGC Checkbox
        self.autogain_var = tk.BooleanVar(value=self.engine.auto_gain_enabled)
        def on_autogain_toggle():
            val = self.autogain_var.get()
            self.engine.set_auto_gain_enabled(val)
            if val:
                self.wavegain_scale.config(state="disabled", troughcolor="#1E1E20", activebackground="#2C2C2E")
                self.wavegain_title.config(text=f"Waveform Gain：Auto (AGC)")
            else:
                self.wavegain_scale.config(state="normal", troughcolor="#2C2C2E", activebackground="#00D2FF")
                self.wavegain_title.config(text=f"Waveform Gain：{self.engine.manual_waveform_gain:.1f}x")
                
        self.autogain_check = tk.Checkbutton(
            self.wavegain_frame,
            text="Auto Gain Control (AGC)",
            variable=self.autogain_var,
            command=on_autogain_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.autogain_check.pack(anchor="w", pady=(0, 5))
        
        # Slider Label
        self.wavegain_title = tk.Label(
            self.wavegain_frame, 
            text=f"Waveform Gain：{self.engine.manual_waveform_gain:.1f}x", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.wavegain_title.pack(anchor="w")
        
        def on_wavegain_slide(val):
            gain_val = float(val)
            self.engine.set_waveform_gain(gain_val)
            self.wavegain_title.config(text=f"Waveform Gain：{gain_val:.1f}x")
            
        self.wavegain_scale = tk.Scale(
            self.wavegain_frame,
            from_=0.1,
            to=4.0,
            resolution=0.1,
            orient="horizontal",
            bg="#1C1C1E",
            troughcolor="#2C2C2E",
            activebackground="#00D2FF",
            highlightthickness=0,
            bd=0,
            showvalue=False,
            command=on_wavegain_slide
        )
        self.wavegain_scale.set(self.engine.manual_waveform_gain)
        self.wavegain_scale.pack(fill="x", pady=(5, 0))
        
        # Call once based on initial state to disable/enable slider
        on_autogain_toggle()
        
        # Mirror Wave Alignment Settings
        self.mirror_align_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.mirror_align_title = tk.Label(
            self.mirror_align_frame, 
            text="Mirror Wave Alignment:", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.mirror_align_title.pack(anchor="w", pady=(0, 5))
        
        self.mirror_align_var = tk.StringVar(value=self.engine.waveform_mirror_type)
        
        def on_mirror_align_change():
            val = self.mirror_align_var.get()
            self.engine.set_waveform_mirror_type(val)
            
        self.mirror_align_center = tk.Radiobutton(
            self.mirror_align_frame,
            text="Center Mirror",
            variable=self.mirror_align_var,
            value="Center",
            command=on_mirror_align_change,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.mirror_align_center.pack(anchor="w", pady=2)
        
        self.mirror_align_edges = tk.Radiobutton(
            self.mirror_align_frame,
            text="Edge Mirror",
            variable=self.mirror_align_var,
            value="Edges",
            command=on_mirror_align_change,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.mirror_align_edges.pack(anchor="w", pady=2)
        
        # Classic Spectrum Flip Settings
        self.spectrum_flip_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.spectrum_flip_title = tk.Label(
            self.spectrum_flip_frame, 
            text="Spectrum Flip Settings:", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.spectrum_flip_title.pack(anchor="w", pady=(0, 5))
        
        # Floating Peaks setting
        self.show_peaks_var = tk.BooleanVar(value=self.engine.show_spectrum_peaks)
        def on_show_peaks_toggle():
            self.engine.set_show_spectrum_peaks(self.show_peaks_var.get())
        self.show_peaks_check = tk.Checkbutton(
            self.spectrum_flip_frame,
            text="Show Floating Peaks",
            variable=self.show_peaks_var,
            command=on_show_peaks_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.show_peaks_check.pack(anchor="w", pady=(2, 6))
        
        # Left Panel Flip Settings
        left_flip_label = tk.Label(
            self.spectrum_flip_frame, 
            text="[ Left Panel (Left Panel) ]", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#FF9F0A"
        )
        left_flip_label.pack(anchor="w", pady=(5, 2))
        
        self.left_flip_v_var = tk.BooleanVar(value=self.engine.left_flip_v)
        def on_left_flip_v_toggle():
            self.engine.set_flip_v("Left", self.left_flip_v_var.get())
        self.left_flip_v_check = tk.Checkbutton(
            self.spectrum_flip_frame,
            text="Vertical Flip",
            variable=self.left_flip_v_var,
            command=on_left_flip_v_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9)
        )
        self.left_flip_v_check.pack(anchor="w", padx=10, pady=2)
        
        self.left_flip_h_var = tk.BooleanVar(value=self.engine.left_flip_h)
        def on_left_flip_h_toggle():
            self.engine.set_flip_h("Left", self.left_flip_h_var.get())
        self.left_flip_h_check = tk.Checkbutton(
            self.spectrum_flip_frame,
            text="Horizontal Flip",
            variable=self.left_flip_h_var,
            command=on_left_flip_h_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9)
        )
        self.left_flip_h_check.pack(anchor="w", padx=10, pady=2)
        
        # Right Panel Flip Settings
        right_flip_label = tk.Label(
            self.spectrum_flip_frame, 
            text="[ Right Panel (Right Panel) ]", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#00D2FF"
        )
        right_flip_label.pack(anchor="w", pady=(10, 2))
        
        self.right_flip_v_var = tk.BooleanVar(value=self.engine.right_flip_v)
        def on_right_flip_v_toggle():
            self.engine.set_flip_v("Right", self.right_flip_v_var.get())
        self.right_flip_v_check = tk.Checkbutton(
            self.spectrum_flip_frame,
            text="Vertical Flip",
            variable=self.right_flip_v_var,
            command=on_right_flip_v_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9)
        )
        self.right_flip_v_check.pack(anchor="w", padx=10, pady=2)
        
        self.right_flip_h_var = tk.BooleanVar(value=self.engine.right_flip_h)
        def on_right_flip_h_toggle():
            self.engine.set_flip_h("Right", self.right_flip_h_var.get())
        self.right_flip_h_check = tk.Checkbutton(
            self.spectrum_flip_frame,
            text="Horizontal Flip",
            variable=self.right_flip_h_var,
            command=on_right_flip_h_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9)
        )
        self.right_flip_h_check.pack(anchor="w", padx=10, pady=2)
        
        # Stereo Separation Settings
        self.stereo_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.stereo_var = tk.BooleanVar(value=self.engine.stereo_separation)
        def on_stereo_toggle():
            val = self.stereo_var.get()
            self.engine.set_stereo_separation(val)
            
        self.stereo_check = tk.Checkbutton(
            self.stereo_frame,
            text="Stereo Separation",
            variable=self.stereo_var,
            command=on_stereo_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.stereo_check.pack(anchor="w", pady=5)
        
        # --- Hardware Status Monitor Dashboard ---
        self.sys_status_frame = tk.Frame(right_frame, bg="#1C1C1E")
        
        self.sys_status_title = tk.Label(
            self.sys_status_frame, 
            text="Hardware Realtime Monitor:", 
            font=("Segoe UI", 9, "bold"), 
            bg="#1C1C1E", 
            fg="#8E8E93"
        )
        self.sys_status_title.pack(anchor="w", pady=(5, 8))
        
        # Floating Peaks setting for system status
        self.sys_show_peaks_var = tk.BooleanVar(value=self.engine.show_spectrum_peaks)
        def on_sys_show_peaks_toggle():
            self.engine.set_show_spectrum_peaks(self.sys_show_peaks_var.get())
        self.sys_show_peaks_check = tk.Checkbutton(
            self.sys_status_frame,
            text="Show Floating Peaks",
            variable=self.sys_show_peaks_var,
            command=on_sys_show_peaks_toggle,
            bg="#1C1C1E",
            fg="#FFFFFF",
            selectcolor="#1C1C1E",
            activebackground="#1C1C1E",
            activeforeground="#FFFFFF",
            font=("Segoe UI", 9, "bold")
        )
        self.sys_show_peaks_check.pack(anchor="w", pady=(2, 6))
        
        # CPU
        self.sys_cpu_lbl = tk.Label(
            self.sys_status_frame,
            text="CPU Usage (C): 0.0%",
            font=("Segoe UI", 9, "bold"),
            bg="#1C1C1E",
            fg="#FF453A"
        )
        self.sys_cpu_lbl.pack(anchor="w", pady=4, padx=10)
        
        # GPU
        self.sys_gpu_lbl = tk.Label(
            self.sys_status_frame,
            text="GPU Usage (G): 0.0%",
            font=("Segoe UI", 9, "bold"),
            bg="#1C1C1E",
            fg="#FF9F0A"
        )
        self.sys_gpu_lbl.pack(anchor="w", pady=4, padx=10)
        
        # RAM
        self.sys_ram_lbl = tk.Label(
            self.sys_status_frame,
            text="RAM Usage (R): 0.0%",
            font=("Segoe UI", 9, "bold"),
            bg="#1C1C1E",
            fg="#30D158"
        )
        self.sys_ram_lbl.pack(anchor="w", pady=4, padx=10)
        
        # Disk
        self.sys_disk_lbl = tk.Label(
            self.sys_status_frame,
            text="Disk Active Time (D): 0.0%",
            font=("Segoe UI", 9, "bold"),
            bg="#1C1C1E",
            fg="#0A84FF"
        )
        self.sys_disk_lbl.pack(anchor="w", pady=4, padx=10)
        
        # GPU Explanation
        self.sys_gpu_note = tk.Label(
            self.sys_status_frame,
            text="* GPU Load Note: Smart selection of maximum multi-GPU 3D rendering engine\n  (Supports seamless switching between iGPU and RX 7700S dGPU)",
            font=("Segoe UI", 8),
            bg="#1C1C1E",
            fg="#636366",
            justify="left"
        )
        self.sys_gpu_note.pack(anchor="w", pady=(10, 0), padx=5)

        # Quick actions placed at the bottom of the right column
        actions_frame = tk.Frame(right_frame, bg="#1C1C1E")
        actions_frame.pack(fill="x", side="bottom", pady=(10, 10))
        
        # Add visual separator and section title to make it an independent block
        actions_sep = tk.Frame(actions_frame, bg="#2C2C2E", height=1)
        actions_sep.pack(fill="x", pady=(0, 10))
        
        actions_title = tk.Label(
            actions_frame,
            text="System Control",
            font=("Segoe UI", 10, "bold"),
            bg="#1C1C1E",
            fg="#8E8E93"
        )
        actions_title.pack(anchor="w", pady=(0, 5))
        
        self.clear_btn = tk.Button(
            actions_frame,
            text="Clear Panel (Off)",
            font=("Segoe UI", 9, "bold"),
            bg="#2C2C2E",
            fg="#FFFFFF",
            activebackground="#3A3A3C",
            activeforeground="#FFFFFF",
            relief="flat",
            bd=0,
            pady=8,
            command=self.controller.clear_all
        )
        self.clear_btn.pack(fill="x", pady=4)
        self.bind_hover(self.clear_btn, "#2C2C2E", "#3A3A3C")

        def on_reset_settings():
            from tkinter import messagebox
            if messagebox.askyesno("Confirm Reset", "Are you sure you want to restore all settings and port mappings to defaults?"):
                self.engine.reset_to_defaults()
                self.preview_paused = False
                self.pause_preview_var.set(False)
                try:
                    cfg = load_config()
                    cfg["preview_paused"] = False
                    save_config(cfg)
                except Exception as e:
                    print(f"Failed to reset preview_paused in config: {e}")

        self.reset_cfg_btn = tk.Button(
            actions_frame,
            text="🗑️ Reset Settings",
            font=("Segoe UI", 9, "bold"),
            bg="#3A3A3C",
            fg="#FF453A",
            activebackground="#4A4A4C",
            activeforeground="#FF6961",
            relief="flat",
            bd=0,
            pady=8,
            command=on_reset_settings
        )
        self.reset_cfg_btn.pack(fill="x", pady=4)
        self.bind_hover(self.reset_cfg_btn, "#3A3A3C", "#4A4A4C")
        
        def on_exit():
            print("User clicked exit...")
            self.root.destroy()
            
        self.exit_btn = tk.Button(
            actions_frame,
            text="Exit Application",
            font=("Segoe UI", 9, "bold"),
            bg="#8E2A2A",
            fg="#FFFFFF",
            activebackground="#B53A3A",
            activeforeground="#FFFFFF",
            relief="flat",
            bd=0,
            pady=8,
            command=on_exit
        )
        self.exit_btn.pack(fill="x", pady=4)
        self.bind_hover(self.exit_btn, "#8E2A2A", "#B53A3A")
        
        # Close window protocol: terminate application when clicking X button
        def on_close():
            print("User clicked close window, terminating application...")
            self.root.destroy()
            
        self.root.protocol("WM_DELETE_WINDOW", on_close)
        
        # Intercept minimize event: hide to system tray, don't show in taskbar
        def on_minimize(event):
            if self.root.state() == 'iconic':
                self.root.after(10, self.root.withdraw)
                
        self.root.bind('<Unmap>', on_minimize)
        # Status synchronization variables
        self.last_polled_mode = None
        self.last_polled_brightness = None
        self.last_polled_density = None
        self.last_polled_conn_count = None
        self.last_polled_port_mapping = None
        self.last_polled_swapped = None
        
        # Start polling and drawing loops
        self.poll_state()
        self.draw_loop()

    def show_window(self):
        """Restore and show window from system tray"""
        self.root.deiconify()
        self.root.state('normal')
        self.root.lift()
        self.root.focus_force()

    def bind_hover(self, widget, normal_bg, hover_bg):
        def on_enter(e):
            if widget['state'] != 'disabled':
                widget.config(bg=hover_bg)
        def on_leave(e):
            if widget['state'] != 'disabled':
                widget.config(bg=normal_bg)
        widget.bind("<Enter>", on_enter)
        widget.bind("<Leave>", on_leave)

    def bind_mode_button_hover(self, mode_id, widget):
        def on_enter(e):
            if self.engine.mode == mode_id:
                widget.config(bg="#00E5FF", fg="#000000")
            else:
                widget.config(bg="#3A3A3C", fg="#FFFFFF")
        def on_leave(e):
            if self.engine.mode == mode_id:
                widget.config(bg="#00D2FF", fg="#000000")
            else:
                widget.config(bg="#2C2C2E", fg="#FFFFFF")
        widget.bind("<Enter>", on_enter)
        widget.bind("<Leave>", on_leave)

    def update_mode_buttons_highlight(self, active_mode):
        for mode_id, btn in self.mode_buttons.items():
            if mode_id == active_mode:
                btn.config(bg="#00D2FF", fg="#000000", activebackground="#00E5FF", activeforeground="#000000")
            else:
                btn.config(bg="#2C2C2E", fg="#FFFFFF", activebackground="#3A3A3C", activeforeground="#FFFFFF")

    def update_density_ui_state(self, is_stars_mode):
        if is_stars_mode:
            self.density_frame.pack(fill="x", padx=15, pady=10)
            self.density_title.config(fg="#8E8E93")
            self.density_scale.config(state="normal", activebackground="#00D2FF")
        else:
            self.density_frame.pack_forget()

    def update_noisegate_ui_state(self, is_audio_mode):
        if is_audio_mode:
            self.noisegate_frame.pack(fill="x", padx=15, pady=10)
            self.noisegate_title.config(fg="#8E8E93")
            self.noisegate_scale.config(state="normal", activebackground="#00D2FF")
        else:
            self.noisegate_frame.pack_forget()

    def update_wavegain_ui_state(self, is_audio_mode):
        if is_audio_mode:
            self.wavegain_frame.pack(fill="x", padx=15, pady=10)
            self.wavegain_title.config(fg="#8E8E93")
            # Dynamically decide slider state and appearance based on auto_gain_enabled
            if self.engine.auto_gain_enabled:
                self.wavegain_scale.config(state="disabled", troughcolor="#1E1E20", activebackground="#2C2C2E")
                self.wavegain_title.config(text=f"Audio Gain: Auto (AGC)")
            else:
                self.wavegain_scale.config(state="normal", troughcolor="#2C2C2E", activebackground="#00D2FF")
                self.wavegain_title.config(text=f"Audio Gain: {self.engine.waveform_gain:.1f}x")
        else:
            self.wavegain_frame.pack_forget()

    def update_mirror_align_ui_state(self, is_horizontal_waveform_mode):
        if is_horizontal_waveform_mode:
            self.mirror_align_frame.pack(fill="x", padx=15, pady=10)
        else:
            self.mirror_align_frame.pack_forget()

    def update_spectrum_flip_ui_state(self, is_spectrum_mode):
        if is_spectrum_mode:
            self.spectrum_flip_frame.pack(fill="x", padx=15, pady=10)
        else:
            self.spectrum_flip_frame.pack_forget()

    def update_stereo_ui_state(self, is_audio_mode):
        if is_audio_mode:
            self.stereo_frame.pack(fill="x", padx=15, pady=10)
        else:
            self.stereo_frame.pack_forget()

    def update_audiodevice_ui_state(self, is_audio_mode):
        if is_audio_mode:
            self.audiodevice_frame.pack(fill="x", padx=15, pady=8)
            self.update_audio_device_label()
        else:
            self.audiodevice_frame.pack_forget()

    def update_audio_device_label(self):
        if hasattr(self, "audiodevice_name_lbl") and self.audiodevice_name_lbl.winfo_exists():
            device_name = self.engine.active_audio_device_name
            if len(device_name) > 38:
                device_name = device_name[:35] + "..."
            self.audiodevice_name_lbl.config(text=f"🔊 {device_name}")
            if device_name in ("Not Active", "No Device Detected", "Scanning..."):
                self.audiodevice_name_lbl.config(fg="#FF9F0A")
            else:
                self.audiodevice_name_lbl.config(fg="#00D2FF")

    def update_sys_status_ui_state(self, is_sys_status_mode):
        if is_sys_status_mode:
            self.sys_status_frame.pack(fill="x", padx=15, pady=10)
        else:
            self.sys_status_frame.pack_forget()

    def update_no_params_label_ui_state(self, current_mode):
        has_params = current_mode in ("Twinkling Stars", "Vertical Spectrum", "Horizontal Waveform", "System Status")
        if has_params:
            self.no_params_label.pack_forget()
        else:
            self.no_params_label.pack(anchor="w", pady=10, after=self.dynamic_label)

    def update_status_display(self):
        # 1. Update connection status display
        conn_count = len(self.controller.serial_connections)
        if conn_count > 0:
            self.status_dot.config(fg="#30D158")
            self.status_label.config(text=f"Connected {conn_count} Module(s) (Physical)")
        else:
            self.status_dot.config(fg="#FF9F0A")
            self.status_label.config(text="Emulator Mode (No Hardware Detected)")

        # 2. Dynamically update calibration card action panel content
        if not hasattr(self, "calib_action_frame") or not self.calib_action_frame.winfo_exists():
            return

        for widget in self.calib_action_frame.winfo_children():
            widget.destroy()

        if conn_count == 0:
            # Emulator dual panel mode - update panel title display
            self.left_title.config(text="Left Panel (Emulator)")
            self.right_title.config(text="Right Panel (Emulator)")

            def swap_ports_action():
                self.controller.swap_ports()
                self.update_status_display()

            swap_btn = tk.Button(
                self.calib_action_frame,
                text="⇄ Swap Left/Right Panels",
                font=("Segoe UI", 9, "bold"),
                bg="#5856D6",
                fg="#FFFFFF",
                activebackground="#706FD3",
                activeforeground="#FFFFFF",
                relief="flat",
                bd=0,
                pady=8,
                command=swap_ports_action
            )
            swap_btn.pack(fill="x")
            self.bind_hover(swap_btn, "#5856D6", "#706FD3")
        elif conn_count == 1:
            # Only 1 physical panel - update panel title display
            port_name = self.controller.serial_connections[0].port
            current_side = "Left Panel" if self.controller.port_mapping["Left"] == port_name else "Right Panel"
            
            if current_side == "Left Panel":
                self.left_title.config(text=f"Left Panel ({port_name})")
                self.right_title.config(text="Right Panel (Disconnected)")
            else:
                self.left_title.config(text="Left Panel (Disconnected)")
                self.right_title.config(text=f"Right Panel ({port_name})")

            def toggle_single_port():
                target = "Right" if current_side == "Left Panel" else "Left"
                self.controller.set_single_port_side(port_name, target)
                self.update_status_display()

            toggle_btn = tk.Button(
                self.calib_action_frame,
                text="Change Alignment (Set to Left/Right Panel)",
                font=("Segoe UI", 9, "bold"),
                bg="#5856D6",
                fg="#FFFFFF",
                activebackground="#706FD3",
                activeforeground="#FFFFFF",
                relief="flat",
                bd=0,
                pady=6,
                command=toggle_single_port
            )
            toggle_btn.pack(fill="x")
            self.bind_hover(toggle_btn, "#5856D6", "#706FD3")
        else:
            # 2 physical panels connected - update panel title display
            p_left = self.controller.port_mapping["Left"]
            p_right = self.controller.port_mapping["Right"]
            self.left_title.config(text=f"Left Panel ({p_left})")
            self.right_title.config(text=f"Right Panel ({p_right})")

            def swap_ports_action():
                self.controller.swap_ports()
                self.update_status_display()

            swap_btn = tk.Button(
                self.calib_action_frame,
                text="⇄ Swap Left/Right Panels",
                font=("Segoe UI", 9, "bold"),
                bg="#5856D6",
                fg="#FFFFFF",
                activebackground="#706FD3",
                activeforeground="#FFFFFF",
                relief="flat",
                bd=0,
                pady=6,
                command=swap_ports_action
            )
            swap_btn.pack(fill="x")
            self.bind_hover(swap_btn, "#5856D6", "#706FD3")

    def poll_state(self):
        """Poll the latest state of animation engine and controller every 100ms for thread-safe updates"""
        try:
            # 1. Check mode
            current_mode = self.engine.mode
            if current_mode != self.last_polled_mode:
                self.last_polled_mode = current_mode
                self.update_mode_buttons_highlight(current_mode)
                self.update_density_ui_state(current_mode == "Twinkling Stars")
                is_audio = current_mode in ("Horizontal Waveform", "Vertical Spectrum")
                self.update_noisegate_ui_state(is_audio)
                self.update_wavegain_ui_state(is_audio)
                self.update_mirror_align_ui_state(current_mode == "Horizontal Waveform")
                self.update_spectrum_flip_ui_state(current_mode == "Vertical Spectrum")
                self.update_stereo_ui_state(is_audio)
                self.update_audiodevice_ui_state(is_audio)
                self.update_sys_status_ui_state(current_mode == "System Status")
                self.update_no_params_label_ui_state(current_mode)
                
            # 2. Check brightness
            current_brightness = self.engine.brightness
            if current_brightness != self.last_polled_brightness:
                self.last_polled_brightness = current_brightness
                current_percent = int(round(current_brightness * 100 / 255))
                if self.brightness_scale.get() != current_percent:
                    self.brightness_scale.set(current_percent)
                self.brightness_label.config(text=f"Global Brightness: {current_percent}% ({current_brightness})")
                self.brightness = current_brightness / 255.0  # Update emulator brightness intensity factor
                
            # 3. Check star density
            current_density = int(self.engine.star_density * 100)
            if current_density != self.last_polled_density:
                self.last_polled_density = current_density
                if self.density_scale.get() != current_density:
                    self.density_scale.set(current_density)
                self.density_title.config(text=f"Star Density: {current_density}%")
                
            # Check show_spectrum_peaks state
            current_show_peaks = self.engine.show_spectrum_peaks
            if current_show_peaks != getattr(self, "last_polled_show_peaks", None):
                self.last_polled_show_peaks = current_show_peaks
                if getattr(self, "show_peaks_var", None):
                    self.show_peaks_var.set(current_show_peaks)
                if getattr(self, "sys_show_peaks_var", None):
                    self.sys_show_peaks_var.set(current_show_peaks)
                
            # 3.5 Check noise gate threshold
            current_noisegate = int(self.engine.noise_gate * 100)
            if current_noisegate != getattr(self, "last_polled_noisegate", None):
                self.last_polled_noisegate = current_noisegate
                if getattr(self, "noisegate_scale", None) and self.noisegate_scale.get() != current_noisegate:
                    self.noisegate_scale.set(current_noisegate)
                if getattr(self, "noisegate_title", None):
                    self.noisegate_title.config(text=f"Noise Gate：{current_noisegate}%")
                
            # 3.55 Check Auto Gain Control (AGC)
            current_autogain = self.engine.auto_gain_enabled
            if current_autogain != getattr(self, "last_polled_autogain", None):
                self.last_polled_autogain = current_autogain
                if getattr(self, "autogain_var", None):
                    self.autogain_var.set(current_autogain)
                # Link and update slider enabled state and appearance
                if current_autogain:
                    self.wavegain_scale.config(state="disabled", troughcolor="#1E1E20", activebackground="#2C2C2E")
                    self.wavegain_title.config(text=f"Audio Gain: Auto (AGC)")
                else:
                    self.wavegain_scale.config(state="normal", troughcolor="#2C2C2E", activebackground="#00D2FF")
                    self.wavegain_title.config(text=f"Audio Gain: {self.engine.manual_waveform_gain:.1f}x")

            # 3.6 Check Waveform Gain multiplier
            current_wavegain = round(self.engine.manual_waveform_gain, 1)
            if current_wavegain != getattr(self, "last_polled_wavegain", None):
                self.last_polled_wavegain = current_wavegain
                if getattr(self, "wavegain_scale", None) and abs(self.wavegain_scale.get() - current_wavegain) > 0.05:
                    self.wavegain_scale.set(current_wavegain)
                if getattr(self, "wavegain_title", None):
                    if self.engine.auto_gain_enabled:
                        self.wavegain_title.config(text=f"Waveform Gain：Auto (AGC)")
                    else:
                        self.wavegain_title.config(text=f"Waveform Gain：{current_wavegain:.1f}x")
                
            # 3.7 Check Mirror Wave alignment axis
            current_mirror_type = self.engine.waveform_mirror_type
            if current_mirror_type != getattr(self, "last_polled_mirror_type", None):
                self.last_polled_mirror_type = current_mirror_type
                if getattr(self, "mirror_align_var", None):
                    self.mirror_align_var.set(current_mirror_type)

            # 3.8 Sync Left/Right panel spectrum flip settings
            current_l_flip_v = self.engine.left_flip_v
            if current_l_flip_v != getattr(self, "last_polled_l_flip_v", None):
                self.last_polled_l_flip_v = current_l_flip_v
                if getattr(self, "left_flip_v_var", None):
                    self.left_flip_v_var.set(current_l_flip_v)
            
            current_l_flip_h = self.engine.left_flip_h
            if current_l_flip_h != getattr(self, "last_polled_l_flip_h", None):
                self.last_polled_l_flip_h = current_l_flip_h
                if getattr(self, "left_flip_h_var", None):
                    self.left_flip_h_var.set(current_l_flip_h)
            
            current_r_flip_v = self.engine.right_flip_v
            if current_r_flip_v != getattr(self, "last_polled_r_flip_v", None):
                self.last_polled_r_flip_v = current_r_flip_v
                if getattr(self, "right_flip_v_var", None):
                    self.right_flip_v_var.set(current_r_flip_v)
            
            current_r_flip_h = self.engine.right_flip_h
            if current_r_flip_h != getattr(self, "last_polled_r_flip_h", None):
                self.last_polled_r_flip_h = current_r_flip_h
                if getattr(self, "right_flip_h_var", None):
                    self.right_flip_h_var.set(current_r_flip_h)

            current_stereo = self.engine.stereo_separation
            if current_stereo != getattr(self, "last_polled_stereo", None):
                self.last_polled_stereo = current_stereo
                if getattr(self, "stereo_var", None):
                    self.stereo_var.set(current_stereo)

            current_audio_device = self.engine.active_audio_device_name
            if current_audio_device != getattr(self, "last_polled_audio_device", None):
                self.last_polled_audio_device = current_audio_device
                self.update_audio_device_label()

            current_conn_count = len(self.controller.serial_connections)
            current_port_mapping = (self.controller.port_mapping.get("Left"), self.controller.port_mapping.get("Right"))
            current_swapped = self.controller.swapped
            if (current_conn_count != self.last_polled_conn_count or
                current_port_mapping != self.last_polled_port_mapping or
                current_swapped != self.last_polled_swapped):
                self.last_polled_conn_count = current_conn_count
                self.last_polled_port_mapping = current_port_mapping
                self.last_polled_swapped = current_swapped
                self.update_status_display()
            
            # 5. If System Status mode, update dashboard values in real-time
            if current_mode == "System Status":
                if getattr(self, "sys_cpu_lbl", None):
                    self.sys_cpu_lbl.config(text=f"CPU Usage (C): {self.engine.sys_cpu_percent:.1f}%")
                if getattr(self, "sys_gpu_lbl", None):
                    self.sys_gpu_lbl.config(text=f"GPU Usage (G): {self.engine.sys_gpu_percent:.1f}%")
                if getattr(self, "sys_ram_lbl", None):
                    self.sys_ram_lbl.config(text=f"RAM Usage (R): {self.engine.sys_ram_percent:.1f}%")
                if getattr(self, "sys_disk_lbl", None):
                    self.sys_disk_lbl.config(text=f"Disk Active Time (D): {self.engine.sys_disk_percent:.1f}%")
            
        except Exception as e:
            print(f"Exception occurred while polling status: {e}")
            
        if self.root.winfo_exists():
            self.root.after(100, self.poll_state)

    def update_grid(self, grid):
        """Legacy single panel update, forward to side-by-side rendering"""
        self.update_dual_grid(grid, grid)

    def update_dual_grid(self, left_grid, right_grid):
        """Buffer the latest grid frame for Left/Right panels"""
        self.left_grid_buffer = left_grid
        self.right_grid_buffer = right_grid
        
    def update_flash_mock(self, grid, side):
        """During flash test, force direct update on corresponding emulator canvas"""
        glow_val = int(255 * self.brightness)
        active_color = f"#{glow_val:02x}{glow_val:02x}{glow_val:02x}" if glow_val > 10 else "#1F1F1F"
        
        canvas = self.left_canvas if side == "Left" else self.right_canvas
        led_ovals = self.left_led_ovals if side == "Left" else self.right_led_ovals
        
        for y in range(9):
            for x in range(34):
                val = grid[y][x]
                if val:
                    canvas.itemconfig(led_ovals[y][x], fill=active_color, outline=active_color)
                else:
                    canvas.itemconfig(led_ovals[y][x], fill="#1F1F1F", outline="#2F2F2F")
        canvas.update_idletasks()

    def draw_loop(self):
        """Main thread renders the frames in the buffer at scheduled times to achieve smooth 30 FPS and absolute thread safety"""
        try:
            if self.preview_paused:
                # When preview is paused, clear the latest buffer grid to prevent backlog and skip Canvas itemconfig & update_idletasks
                self.left_grid_buffer = None
                self.right_grid_buffer = None
            else:
                glow_val = int(255 * self.brightness)
                active_color = f"#{glow_val:02x}{glow_val:02x}{glow_val:02x}" if glow_val > 10 else "#1F1F1F"
                color_changed = (active_color != self.last_drawn_color)
                self.last_drawn_color = active_color
                
                # 1. Render Left Panel
                if self.left_grid_buffer is not None:
                    grid = self.left_grid_buffer
                    self.left_grid_buffer = None
                    
                    for y in range(9):
                        for x in range(34):
                            val = grid[y][x]
                            if color_changed or val != self.last_drawn_left_grid[y][x]:
                                self.last_drawn_left_grid[y][x] = val
                                if val:
                                    self.left_canvas.itemconfig(self.left_led_ovals[y][x], fill=active_color, outline=active_color)
                                else:
                                    self.left_canvas.itemconfig(self.left_led_ovals[y][x], fill="#1F1F1F", outline="#2F2F2F")
                                    
                # 2. Render Right Panel
                if self.right_grid_buffer is not None:
                    grid = self.right_grid_buffer
                    self.right_grid_buffer = None
                    
                    for y in range(9):
                        for x in range(34):
                            val = grid[y][x]
                            if color_changed or val != self.last_drawn_right_grid[y][x]:
                                self.last_drawn_right_grid[y][x] = val
                                if val:
                                    self.right_canvas.itemconfig(self.right_led_ovals[y][x], fill=active_color, outline=active_color)
                                else:
                                    self.right_canvas.itemconfig(self.right_led_ovals[y][x], fill="#1F1F1F", outline="#2F2F2F")
                                    
                self.left_canvas.update_idletasks()
                self.right_canvas.update_idletasks()
                
        except Exception as e:
            print(f"Drawing loop rendering exception: {e}")
            
        if self.root.winfo_exists():
            self.root.after(33, self.draw_loop)

# ==============================================================================
# 3. LED Matrix Serial Port Control Class (LEDMatrixController)
# ==============================================================================
class LEDMatrixController:
    def __init__(self):
        self.serial_connections = []
        self.ports = []
        self.mock_window = None
        self.use_mock = False
        self.lock = threading.Lock()  # Thread lock to protect serial_connections
        
        # Left and right side panel physical port mappings and connection references
        self.left_serial = None
        self.right_serial = None
        self.port_mapping = {"Left": None, "Right": None}
        self.swapped = False  # Track whether Left/Right panels are swapped
        self.flash_side = None  # Side currently undergoing flash test ('Left' or 'Right')

    def find_devices(self):
        """Scan system COM ports and auto-identify Framework LED Matrix modules (VID: 0x32AC, PID: 0x0020)"""
        devices = []
        for port in serial.tools.list_ports.comports():
            if port.vid == 0x32AC and port.pid == 0x0020:
                devices.append(port.device)
        return devices

    def connect(self, on_connect_cb=None):
        """Connect all detected LED matrix modules, switch to emulator mode if no hardware (non-blocking async)"""
        # 1. Sync detect devices to make quick Mock decisions
        self.ports = self.find_devices()
        self.use_mock = (len(self.ports) == 0)
        print(f"Detected Framework LED Matrix serial ports: {self.ports}")

        # 2. Async open serial ports to prevent blocking main/GUI threads
        def _connect_inner():
            with self.lock:
                self._close_under_lock()
                for p in self.ports:
                    try:
                        # Add write_timeout to avoid threads getting stuck when write buffer is full
                        ser = serial.Serial(p, 115200, timeout=0.1, write_timeout=1.0)
                        self.serial_connections.append(ser)
                        print(f"Successfully established connection with serial port {p} ")
                    except Exception as e:
                        print(f"Unable to open serial port {p}: {e}")

                # Read and apply left/right side mapping settings
                self._apply_mappings_under_lock()

                # If no successful connections are found after opening, switch back to Mock mode
                if len(self.serial_connections) == 0:
                    self.use_mock = True
                else:
                    self.use_mock = False

            # Call callback after connection (e.g. apply brightness and initial screen)
            if on_connect_cb:
                try:
                    on_connect_cb()
                except Exception as e:
                    print(f"Failed to execute connection callback: {e}")

            # After status change, asynchronously notify GUI to update status display
            if self.mock_window:
                try:
                    self.mock_window.root.after(0, self.mock_window.update_status_display)
                except:
                    pass

        threading.Thread(target=_connect_inner, daemon=True).start()

    def _apply_mappings_under_lock(self):
        """Read config file and map connected serial port objects to left/right sides"""
        config = load_config()
        saved_left = config.get("left_port")
        saved_right = config.get("right_port")

        available_ports = [ser.port for ser in self.serial_connections]
        print(f"Available serial port connections: {available_ports}")

        # If no physical serial ports, apply emulator virtual ports to test swap feature
        if not available_ports:
            # Prioritize loading virtual ports from config, else default to COM3 and COM4
            self.port_mapping = {
                "Left": saved_left or "COM3 (Left)",
                "Right": saved_right or "COM4 (Right)"
            }
            self.left_serial = None
            self.right_serial = None
            
            # If config file is empty, automatically save initial virtual ports
            if not saved_left or not saved_right:
                save_config({
                    "left_port": self.port_mapping["Left"],
                    "right_port": self.port_mapping["Right"]
                })
            print(f"Emulator initialized virtual panel mapping -> Left: {self.port_mapping['Left']}, Right: {self.port_mapping['Right']}")
            return

        self.port_mapping = {"Left": None, "Right": None}
        self.left_serial = None
        self.right_serial = None

        # Prioritize applying saved settings
        assigned_serials = set()
        
        # 1. Try mapping Left Panel
        if saved_left in available_ports:
            for ser in self.serial_connections:
                if ser.port == saved_left:
                    self.left_serial = ser
                    self.port_mapping["Left"] = saved_left
                    assigned_serials.add(ser)
                    break

        # 2. Try mapping Right Panel
        if saved_right in available_ports:
            for ser in self.serial_connections:
                if ser.port == saved_right:
                    self.right_serial = ser
                    self.port_mapping["Right"] = saved_right
                    assigned_serials.add(ser)
                    break

        # 3. Process unassigned serial port connections
        unassigned_serials = [ser for ser in self.serial_connections if ser not in assigned_serials]
        for ser in unassigned_serials:
            if self.left_serial is None:
                self.left_serial = ser
                self.port_mapping["Left"] = ser.port
            elif self.right_serial is None:
                self.right_serial = ser
                self.port_mapping["Right"] = ser.port

        print(f"Final panel mapping -> Left: {self.port_mapping['Left']}, Right: {self.port_mapping['Right']}")
        
        # Auto save latest status
        save_config({
            "left_port": self.port_mapping["Left"],
            "right_port": self.port_mapping["Right"]
        })

    def swap_ports(self):
        """Swap Left and Right Panel connections and settings, and save to config file"""
        with self.lock:
            self.left_serial, self.right_serial = self.right_serial, self.left_serial
            self.port_mapping["Left"], self.port_mapping["Right"] = self.port_mapping["Right"], self.port_mapping["Left"]
            self.swapped = not self.swapped  # Toggle swapped state flag
            
            print(f"Swapped panel mapping -> Left: {self.port_mapping['Left']}, Right: {self.port_mapping['Right']} (swapped={self.swapped})")
            
            save_config({
                "left_port": self.port_mapping["Left"],
                "right_port": self.port_mapping["Right"]
            })
            
        if self.mock_window:
            try:
                self.mock_window.root.after(0, self.mock_window.update_status_display)
            except:
                pass

    def set_single_port_side(self, port_name, target_side):
        """Under single panel config, assign port to Left Panel or Right Panel"""
        with self.lock:
            if target_side == "Left":
                self.port_mapping["Left"] = port_name
                self.port_mapping["Right"] = None
                self.left_serial = next((ser for ser in self.serial_connections if ser.port == port_name), None)
                self.right_serial = None
            else:
                self.port_mapping["Right"] = port_name
                self.port_mapping["Left"] = None
                self.right_serial = next((ser for ser in self.serial_connections if ser.port == port_name), None)
                self.left_serial = None
                
            print(f"Set single panel mapping -> {port_name} set to {target_side}")
            
            save_config({
                "left_port": self.port_mapping["Left"],
                "right_port": self.port_mapping["Right"]
            })
            
        if self.mock_window:
            try:
                self.mock_window.root.after(0, self.mock_window.update_status_display)
            except:
                pass

    def reset_port_mapping_to_defaults(self):
        """Reset serial port mappings to defaults and automatically re-apply"""
        with self.lock:
            self.port_mapping = {"Left": None, "Right": None}
            self.swapped = False
            
            # Try to delete/clear saved port config in the config file
            try:
                config = load_config()
                if "left_port" in config:
                    del config["left_port"]
                if "right_port" in config:
                    del config["right_port"]
                save_config(config)
            except Exception as e:
                print(f"Failed to clear ports in config: {e}")
                
            self._apply_mappings_under_lock()
            
        if self.mock_window:
            try:
                self.mock_window.root.after(0, self.mock_window.update_status_display)
            except:
                pass

    def _get_character_grid(self, char):
        """Generate matrix grid for capital letter L or R"""
        grid = [[False] * 34 for _ in range(9)]
        if char == 'L':
            # Draw 'L'
            for col in [2, 3]:
                for row in range(5, 29):
                    grid[col][row] = True
            for col in [4, 5, 6]:
                for row in range(27, 29):
                    grid[col][row] = True
        elif char == 'R':
            # Draw 'R'
            for col in [2, 3]:
                for row in range(5, 29):
                    grid[col][row] = True
            # Upper horizontal bar
            for col in [4, 5, 6]:
                for row in [5, 6]:
                    grid[col][row] = True
            # Right semi-circle arc
            for col in [6, 7]:
                for row in range(7, 16):
                    grid[col][row] = True
            # Middle horizontal bar
            for col in [4, 5]:
                for row in [15, 16]:
                    grid[col][row] = True
            # Diagonal leg
            for row in range(17, 29):
                col = 4 + int((row - 17) * 3 / 11)
                col = min(8, max(2, col))
                grid[col][row] = True
                if col + 1 < 9:
                    grid[col + 1][row] = True
        return grid

    def flash_panel(self, side):
        """Non-blocking asynchronous flashing of specified panel, displaying L or R"""
        if self.flash_side is not None:
            return  # Avoid duplicate trigger
            
        def _flash_inner():
            self.flash_side = side
            ser = self.left_serial if side == "Left" else self.right_serial
            
            grid = self._get_character_grid('L' if side == "Left" else 'R')
            empty_grid = [[False] * 34 for _ in range(9)]
            
            packed_grid = pack_grid(grid)
            packed_empty = pack_grid(empty_grid)
            
            packet_on = bytes([0x32, 0xAC, 0x06]) + packed_grid
            packet_off = bytes([0x32, 0xAC, 0x06]) + packed_empty
            
            print(f"Start {side} panel flashing alignment test...")
            
            # Flash 4 times
            for i in range(4):
                if ser:
                    try:
                        ser.write(packet_on)
                        ser.flush()
                    except Exception as e:
                        print(f"Failed to send flashing command: {e}")
                
                if self.mock_window:
                    try:
                        self.mock_window.update_flash_mock(grid, side)
                    except:
                        pass
                time.sleep(0.3)
                
                if ser:
                    try:
                        ser.write(packet_off)
                        ser.flush()
                    except Exception as e:
                        print(f"Failed to send close command: {e}")
                        
                if self.mock_window:
                    try:
                        self.mock_window.update_flash_mock(empty_grid, side)
                    except:
                        pass
                time.sleep(0.2)
                
            self.flash_side = None
            print(f"End {side} panel flashing alignment test.")
            
        threading.Thread(target=_flash_inner, daemon=True).start()

    def set_brightness(self, level):
        """Set global brightness, send command 0x00, value range 0-255 (thread-safe)"""
        packet = bytes([0x32, 0xAC, 0x00, level])
        with self.lock:
            for ser in self.serial_connections:
                try:
                    ser.write(packet)
                    ser.flush()
                except Exception as e:
                    print(f"Failed to send brightness setting to serial port {ser.port}: {e}")
                
        if self.mock_window:
            self.mock_window.brightness = level / 255.0

    def draw_dual_frame(self, left_grid, right_grid):
        """Draw left and right grids to Left/Right Panels respectively, command 0x06 (DrawBW) (thread-safe)"""
        # If alignment flash test is running, block normal frames to avoid interference
        if self.flash_side is not None:
            return
            
        with self.lock:
            # 1. Write to Left Panel
            if self.left_serial:
                packed_left = pack_grid(left_grid)
                packet_left = bytes([0x32, 0xAC, 0x06]) + packed_left
                try:
                    self.left_serial.write(packet_left)
                except Exception as e:
                    print(f"Failed to send frame to left serial port {self.left_serial.port}: {e}")

            # 2. Write to Right Panel
            if self.right_serial:
                packed_right = pack_grid(right_grid)
                packet_right = bytes([0x32, 0xAC, 0x06]) + packed_right
                try:
                    self.right_serial.write(packet_right)
                except Exception as e:
                    print(f"Failed to send frame to right serial port {self.right_serial.port}: {e}")

        # 3. Update matrix emulator
        if self.mock_window:
            try:
                # Use swapped flag to sync and swap emulator canvas rendering
                if self.swapped:
                    self.mock_window.update_dual_grid(right_grid, left_grid)
                else:
                    self.mock_window.update_dual_grid(left_grid, right_grid)
            except Exception as e:
                self.mock_window = None

    def draw_binary_frame(self, grid):
        """Compatible with legacy interface, auto-sync single grid to both panels"""
        self.draw_dual_frame(grid, grid)

    def clear_all(self):
        """Clear screen (All Off)"""
        grid = [[False] * 34 for _ in range(9)]
        self.draw_binary_frame(grid)

    def close(self):
        """Close all serial ports"""
        with self.lock:
            self._close_under_lock()

    def _close_under_lock(self):
        for ser in self.serial_connections:
            try:
                ser.close()
                print(f"Close serial port: {ser.port}")
            except:
                pass
        self.serial_connections.clear()
        self.left_serial = None
        self.right_serial = None

# ==============================================================================
# 4. Mode Control and Animation Thread Engine (AnimationEngine)
# ==============================================================================
class AnimationEngine:
    def __init__(self, controller):
        self.controller = controller
        
        # Load all config parameters
        config = load_config()
        self.mode = config.get("mode", "All On")
        self.brightness = config.get("brightness", 128)
        self.star_density = config.get("star_density", 0.10)
        self.noise_gate = config.get("noise_gate", 0.05)
        self.manual_waveform_gain = config.get("manual_waveform_gain", 1.0)
        self.auto_gain_enabled = config.get("auto_gain_enabled", True)
        # Apply manual or AGC waveform gain based on state
        self.waveform_gain = self.manual_waveform_gain if not self.auto_gain_enabled else 1.0
        
        self.waveform_mirror_type = config.get("waveform_mirror_type", "Center")
        self.left_flip_v = config.get("left_flip_v", False)
        self.left_flip_h = config.get("left_flip_h", True)
        self.right_flip_v = config.get("right_flip_v", False)
        self.right_flip_h = config.get("right_flip_h", False)
        self.stereo_separation = config.get("stereo_separation", True)
        self.show_spectrum_peaks = config.get("show_spectrum_peaks", False)

        self.recent_max_amp = 0.1      # Recent peak amplitude, default is 0.1
        self.running = False
        self.thread = None
        
        # Audio capture related
        self.pyaudio_instance = None
        self.audio_stream = None
        self.active_audio_device_name = "Not Active"
        
        # Star animation state (Separate left/right panels)
        self.left_active_stars = set()
        self.right_active_stars = set()
        
        # Horizontal waveform smooth buffer (Separate left/right panels)
        self.left_horizontal_smooth = [0.0] * 9
        self.right_horizontal_smooth = [0.0] * 9
        
        # Spectrum physical simulation state variables (Separate left/right panels)
        self.left_spectrum_smooth = [0.0] * 9
        self.right_spectrum_smooth = [0.0] * 9
        self.left_spectrum_peaks = [0.0] * 9
        self.right_spectrum_peaks = [0.0] * 9
        self.left_spectrum_peak_hold = [0] * 9
        self.right_spectrum_peak_hold = [0] * 9

        # System monitor real-time and smooth status
        self.sys_cpu_percent = 0.0
        self.sys_gpu_percent = 0.0
        self.sys_ram_percent = 0.0
        self.sys_disk_percent = 0.0
        
        self.sys_cpu_smooth = 0.0
        self.sys_gpu_smooth = 0.0
        self.sys_ram_smooth = 0.0
        self.sys_disk_smooth = 0.0
        
        self.sys_cpu_peak = 0.0
        self.sys_gpu_peak = 0.0
        self.sys_ram_peak = 0.0
        self.sys_disk_peak = 0.0
        
        self.sys_cpu_peak_hold = 0
        self.sys_gpu_peak_hold = 0
        self.sys_ram_peak_hold = 0
        self.sys_disk_peak_hold = 0

        # Trigger event for immediate background system status update
        self.sys_monitor_trigger = threading.Event()

        # Start background hardware status monitor thread
        self.sys_monitor_thread = threading.Thread(target=self._system_monitor_loop)
        self.sys_monitor_thread.daemon = True
        self.sys_monitor_thread.start()

    def _system_monitor_loop(self):
        """Background thread: update CPU, GPU, RAM, Disk usage every 1.5s"""
        while True:
            # Clear trigger event
            self.sys_monitor_trigger.clear()
            
            # Only perform queries when in System Status mode to keep CPU overhead at 0%!
            if self.mode == "System Status":
                # 1. Get CPU %
                try:
                    import psutil
                    self.sys_cpu_percent = psutil.cpu_percent(interval=None)
                except Exception as e:
                    self.sys_cpu_percent = 15.0

                # 2. Get RAM %
                try:
                    import ctypes
                    class MEMORYSTATUSEX(ctypes.Structure):
                        _fields_ = [
                            ("dwLength", ctypes.c_ulong),
                            ("dwMemoryLoad", ctypes.c_ulong),
                            ("ullTotalPhys", ctypes.c_ulonglong),
                            ("ullAvailPhys", ctypes.c_ulonglong),
                            ("ullTotalPageFile", ctypes.c_ulonglong),
                            ("ullAvailPageFile", ctypes.c_ulonglong),
                            ("ullTotalVirtual", ctypes.c_ulonglong),
                            ("ullAvailVirtual", ctypes.c_ulonglong),
                            ("ullAvailExtendedVirtual", ctypes.c_ulonglong)
                        ]
                    stat = MEMORYSTATUSEX()
                    stat.dwLength = ctypes.sizeof(MEMORYSTATUSEX)
                    ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(stat))
                    self.sys_ram_percent = float(stat.dwMemoryLoad)
                except Exception as e:
                    self.sys_ram_percent = 30.0

                # 3 & 4. Get GPU and Disk Active Time % via PowerShell performance counter to reduce CPU and process overhead
                try:
                    import subprocess
                    import json
                    ps_cmd = 'Get-Counter -Counter "\\GPU Engine(*engtype_3D)\\Utilization Percentage", "\\PhysicalDisk(_Total)\\% Disk Time" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty CounterSamples | Select-Object -Property Path, CookedValue | ConvertTo-Json'
                    startupinfo = subprocess.STARTUPINFO()
                    startupinfo.dwFlags |= subprocess.STARTF_USESHOWWINDOW
                    startupinfo.wShowWindow = 0 # SW_HIDE
                    res = subprocess.check_output(
                        ['powershell', '-NoProfile', '-Command', ps_cmd],
                        text=True,
                        startupinfo=startupinfo,
                        creationflags=0x08000000
                    )
                    
                    gpu_val = 0.0
                    disk_val = 0.0
                    
                    if res.strip():
                        data = json.loads(res.strip())
                        items = []
                        if isinstance(data, dict):
                            items = [data]
                        elif isinstance(data, list):
                            items = data
                            
                        gpu_vals = []
                        for item in items:
                            path = item.get('Path', '').lower()
                            val = float(item.get('CookedValue', 0.0))
                            if 'gpu engine' in path:
                                gpu_vals.append(val)
                            elif 'physicaldisk' in path:
                                disk_val = val
                                
                        if gpu_vals:
                            gpu_val = max(gpu_vals)
                            
                    self.sys_gpu_percent = min(100.0, max(0.0, gpu_val))
                    self.sys_disk_percent = min(100.0, max(0.0, disk_val))
                except Exception as e:
                    self.sys_gpu_percent = 5.0
                    self.sys_disk_percent = 10.0
            
            # Wait for 1.5 seconds or until triggered/interrupted by mode switch
            self.sys_monitor_trigger.wait(timeout=1.5)

    def start(self):
        self.running = True
        self.thread = threading.Thread(target=self._loop)
        self.thread.daemon = True
        self.thread.start()

    def stop(self):
        self.running = False
        # Close audio stream before joining thread to release blocking states
        self.stop_audio()
        if self.thread:
            self.thread.join(timeout=1.5)

    def _save_settings_to_config(self):
        """Helper to serialize all current engine configuration parameters into config file"""
        try:
            config = load_config()
            config["mode"] = self.mode
            config["brightness"] = self.brightness
            config["star_density"] = self.star_density
            config["noise_gate"] = self.noise_gate
            config["manual_waveform_gain"] = self.manual_waveform_gain
            config["auto_gain_enabled"] = self.auto_gain_enabled
            config["waveform_mirror_type"] = self.waveform_mirror_type
            config["left_flip_v"] = self.left_flip_v
            config["left_flip_h"] = self.left_flip_h
            config["right_flip_v"] = self.right_flip_v
            config["right_flip_h"] = self.right_flip_h
            config["stereo_separation"] = self.stereo_separation
            config["show_spectrum_peaks"] = self.show_spectrum_peaks
            save_config(config)
        except Exception as e:
            print(f"Failed to save configuration settings: {e}")

    def reset_to_defaults(self):
        """Restore all configuration parameters to initial factory default values"""
        print("Restoring all configuration settings to default values...")
        self.mode = "All On"
        self.brightness = 128
        self.star_density = 0.10
        self.noise_gate = 0.05
        self.manual_waveform_gain = 1.0
        self.auto_gain_enabled = True
        self.waveform_gain = 1.0
        self.waveform_mirror_type = "Center"
        self.left_flip_v = False
        self.left_flip_h = True
        self.right_flip_v = False
        self.right_flip_h = False
        self.stereo_separation = True
        self.show_spectrum_peaks = False
        
        # Reset serial port assignments
        self.controller.reset_port_mapping_to_defaults()
        
        # Save changes to config
        self._save_settings_to_config()
        
        # Immediate action adjustments
        self.controller.clear_all()
        self._send_all_on()
        self.controller.set_brightness(self.brightness)

    def set_mode(self, mode):
        if self.mode == mode:
            return
        print(f"Mode switched to: {mode}")
        self.mode = mode
        
        # Clear screen first when changing modes
        self.controller.clear_all()
        # Force refresh of All On screen
        if mode == "All On":
            self._send_all_on()
        elif mode == "System Status":
            # Quick sync update for CPU and RAM to avoid starting from zero
            try:
                import psutil
                self.sys_cpu_percent = psutil.cpu_percent(interval=None)
            except:
                self.sys_cpu_percent = 15.0
            
            try:
                import ctypes
                class MEMORYSTATUSEX(ctypes.Structure):
                    _fields_ = [
                        ("dwLength", ctypes.c_ulong),
                        ("dwMemoryLoad", ctypes.c_ulong),
                        ("ullTotalPhys", ctypes.c_ulonglong),
                        ("ullAvailPhys", ctypes.c_ulonglong),
                        ("ullTotalPageFile", ctypes.c_ulonglong),
                        ("ullAvailPageFile", ctypes.c_ulonglong),
                        ("ullTotalVirtual", ctypes.c_ulonglong),
                        ("ullAvailVirtual", ctypes.c_ulonglong),
                        ("ullAvailExtendedVirtual", ctypes.c_ulonglong)
                    ]
                stat = MEMORYSTATUSEX()
                stat.dwLength = ctypes.sizeof(MEMORYSTATUSEX)
                ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(stat))
                self.sys_ram_percent = float(stat.dwMemoryLoad)
            except:
                self.sys_ram_percent = 30.0
            
            # Initialize smooth values to immediately reflect actual values, avoiding a slow ramp up from 0
            self.sys_cpu_smooth = self.sys_cpu_percent
            self.sys_gpu_smooth = self.sys_gpu_percent if self.sys_gpu_percent > 0 else 10.0
            self.sys_ram_smooth = self.sys_ram_percent
            self.sys_disk_smooth = self.sys_disk_percent if self.sys_disk_percent > 0 else 5.0
            
            self.sys_cpu_peak = self.sys_cpu_smooth
            self.sys_gpu_peak = self.sys_gpu_smooth
            self.sys_ram_peak = self.sys_ram_smooth
            self.sys_disk_peak = self.sys_disk_smooth

            # Trigger background system monitor thread to update GPU and Disk immediately
            self.sys_monitor_trigger.set()
        
        self._save_settings_to_config()

    def set_brightness(self, brightness):
        self.brightness = brightness
        self.controller.set_brightness(brightness)
        print(f"Brightness set to: {brightness}")
        self._save_settings_to_config()

    def set_density(self, density):
        self.star_density = density
        print(f"Star density adjusted to: {density * 100:.0f}%")
        self._save_settings_to_config()

    def set_noise_gate(self, noise_gate):
        self.noise_gate = noise_gate
        print(f"Noise Gate adjusted to: {noise_gate * 100:.0f}%")
        self._save_settings_to_config()

    def set_waveform_gain(self, gain):
        self.manual_waveform_gain = gain
        if not self.auto_gain_enabled:
            self.waveform_gain = gain
        print(f"Waveform Gain multiplier adjusted to: {gain:.1f}x")
        self._save_settings_to_config()

    def set_auto_gain_enabled(self, enabled):
        self.auto_gain_enabled = enabled
        if not enabled:
            # When disabling AGC, restore previously manual configured value
            self.waveform_gain = self.manual_waveform_gain
        print(f"Auto Gain Control (AGC) switched to: {'Enabled' if enabled else 'Disabled'}")
        self._save_settings_to_config()

    def set_stereo_separation(self, enabled):
        self.stereo_separation = enabled
        print(f"Stereo separation switched to: {'Enabled' if enabled else 'Disabled'}")
        self._save_settings_to_config()

    def set_show_spectrum_peaks(self, enabled):
        self.show_spectrum_peaks = enabled
        print(f"Spectrum peak dots switched to: {'Enabled' if enabled else 'Disabled'}")
        self._save_settings_to_config()

    def set_waveform_mirror_type(self, mirror_type):
        self.waveform_mirror_type = mirror_type
        print(f"Mirror wave alignment mode switched to: {'Center' if mirror_type == 'Center' else 'Edges'}")
        self._save_settings_to_config()

    def set_flip_v(self, side, enabled):
        if side == "Left":
            self.left_flip_v = enabled
        else:
            self.right_flip_v = enabled
        print(f"{side} panel vertical flip switched to: {'Enabled' if enabled else 'Disabled'}")
        self._save_settings_to_config()

    def set_flip_h(self, side, enabled):
        if side == "Left":
            self.left_flip_h = enabled
        else:
            self.right_flip_h = enabled
        print(f"{side} panel horizontal flip switched to: {'Enabled' if enabled else 'Disabled'}")
        self._save_settings_to_config()


    def start_audio(self):
        """Initialize PyAudioWPatch and start WASAPI Loopback capture"""
        if pyaudio is None:
            self.active_audio_device_name = "PyAudio not installed"
            print("[Warning] PyAudioWPatch package not found. Audio waveform mode cannot be enabled.")
            return
            
        try:
            self.active_audio_device_name = "Scanning..."
            self.stop_audio()
            self.pyaudio_instance = pyaudio.PyAudio()
            
            loopback_device = None
            # Prioritize using PyAudioWPatch fast API to get WASAPI Loopback device
            try:
                loopback_device = self.pyaudio_instance.get_default_wasapi_loopback()
            except Exception as e:
                print(f"Cannot directly get default WASAPI Loopback device: {e}, falling back to regular search.")
            
            # Fallback to traditional search if fast API fails
            if not loopback_device:
                # Find WASAPI Host API
                wasapi_info = None
                for i in range(self.pyaudio_instance.get_host_api_count()):
                    api_info = self.pyaudio_instance.get_host_api_info_by_index(i)
                    if api_info["type"] == pyaudio.paWASAPI:
                        wasapi_info = api_info
                        break
                        
                if not wasapi_info:
                    self.active_audio_device_name = "No Device Detected"
                    print("[Error] System does not support WASAPI, loopback audio capture unavailable.")
                    return
    
                # Find WASAPI Loopback default output device
                default_output = self.pyaudio_instance.get_default_output_device_info()
                
                # Use PyAudioWPatch specific method to find loopback device
                for device_idx in range(self.pyaudio_instance.get_device_count()):
                    dev_info = self.pyaudio_instance.get_device_info_by_index(device_idx)
                    if dev_info["hostApi"] == wasapi_info["index"] and dev_info["isLoopbackDevice"]:
                        # If name matches default speaker
                        if default_output["name"] in dev_info["name"]:
                            loopback_device = dev_info
                            break
                
                # Find any loopback device if no exact match
                if not loopback_device:
                    for device_idx in range(self.pyaudio_instance.get_device_count()):
                        dev_info = self.pyaudio_instance.get_device_info_by_index(device_idx)
                        if dev_info["hostApi"] == wasapi_info["index"] and dev_info["isLoopbackDevice"]:
                            loopback_device = dev_info
                            break
    
                if not loopback_device:
                    print("[Error] Cannot find suitable WASAPI speaker loopback recording device, trying Stereo Mix.")
                    for device_idx in range(self.pyaudio_instance.get_device_count()):
                        dev_info = self.pyaudio_instance.get_device_info_by_index(device_idx)
                        if "loopback" in dev_info["name"].lower() or "stereo mix" in dev_info["name"].lower():
                            loopback_device = dev_info
                            break
    
            if not loopback_device:
                self.active_audio_device_name = "No Device Detected"
                print("[Error] Cannot find any loopback device for system audio capture, unable to start audio mode.")
                return
 
            self.active_audio_device_name = loopback_device['name']
            print(f"Audio capture active, selected device: {loopback_device['name']}")
            
            # Create recording stream
            rate = int(loopback_device["defaultSampleRate"])
            channels = loopback_device["maxInputChannels"]
            self.audio_stream = self.pyaudio_instance.open(
                format=pyaudio.paInt16,
                channels=channels,
                rate=rate,
                input=True,
                input_device_index=loopback_device["index"],
                frames_per_buffer=512
            )
        except Exception as e:
            self.active_audio_device_name = "No Device Detected"
            print(f"Failed to start audio loopback: {e}")
            self.stop_audio()
 
    def stop_audio(self):
        """Close audio stream and objects"""
        if self.audio_stream:
            try:
                self.audio_stream.stop_stream()
                self.audio_stream.close()
            except:
                pass
            self.audio_stream = None
            
        if self.pyaudio_instance:
            try:
                self.pyaudio_instance.terminate()
            except:
                pass
            self.pyaudio_instance = None
            
        if self.active_audio_device_name != "Scanning...":
            self.active_audio_device_name = "Not Active"

    def rescan_audio_devices(self):
        """Force rescan audio devices and restart audio capture if in audio mode"""
        print("Rescanning audio source devices...")
        if self.mode in ("Horizontal Waveform", "Vertical Spectrum"):
            self.start_audio()
        else:
            self.stop_audio()

    def _send_all_on(self):
        """Send all-on frame"""
        grid = [[True] * 34 for _ in range(9)]
        self.controller.draw_binary_frame(grid)

    def _update_stars_frame(self, side="Left"):
        """Random star animation algorithm (Separate left/right panels to produce independent twinkling effects)"""
        target_count = int(306 * self.star_density)
        active_stars = self.left_active_stars if side == "Left" else self.right_active_stars
        
        # 15% chance of old star dying out to simulate twinkling
        still_active = set()
        for star in active_stars:
            if random.random() > 0.15:
                still_active.add(star)
                
        # Fill in new stars if current count is low
        while len(still_active) < target_count:
            y = random.randint(0, 8)
            x = random.randint(0, 33)
            still_active.add((y, x))
            
        active_stars.clear()
        active_stars.update(still_active)
        
        # Create grid map
        grid = [[False] * 34 for _ in range(9)]
        for y, x in active_stars:
            grid[y][x] = True
        return grid


    def _process_horizontal_wave(self, data):
        """
        Horizontal symmetric mirror wave (Horizontal Mirror Wave)
        Supports stereo separation: Left Panel displays left channel, Right Panel displays right channel.
        """
        count = len(data) // 2
        if count == 0:
            # Smoothly decay existing amplitude when no data
            for y in range(9):
                self.left_horizontal_smooth[y] *= 0.75
                self.right_horizontal_smooth[y] *= 0.75
            return self._build_horizontal_grid("Left"), self._build_horizontal_grid("Right")

        samples_arr = np.frombuffer(data, dtype=np.int16).astype(np.float32)
        channels = self.audio_stream._channels if self.audio_stream else 2

        # Track recent volume peak (AGC algorithm)
        if len(samples_arr) > 0:
            frame_max_amp = np.max(np.abs(samples_arr)) / 32768.0
            
            if frame_max_amp > self.recent_max_amp:
                # Fast adaptation to loud volumes
                self.recent_max_amp = self.recent_max_amp * 0.15 + frame_max_amp * 0.85
            else:
                # Slow decay to restore sensitivity
                self.recent_max_amp = self.recent_max_amp * 0.995 + frame_max_amp * 0.005
                
            self.recent_max_amp = max(self.recent_max_amp, 0.018)
            
            # If Auto Gain is enabled, dynamically adjust waveform_gain
            if self.auto_gain_enabled:
                target_gain = 0.85 / self.recent_max_amp
                target_gain = max(0.2, min(target_gain, 6.0))
                self.waveform_gain = self.waveform_gain * 0.92 + target_gain * 0.08

        # Stereo channel separation
        if channels >= 2:
            num_frames = len(samples_arr) // channels
            reshaped = samples_arr[:num_frames * channels].reshape(-1, channels)
            if self.stereo_separation:
                left_samples = reshaped[:, 0]
                right_samples = reshaped[:, 1]
            else:
                # Downmix to mono by averaging channels
                mono_samples = np.mean(reshaped, axis=1)
                left_samples = mono_samples
                right_samples = mono_samples
        else:
            left_samples = samples_arr
            right_samples = samples_arr

        # Calculate smooth amplitudes for left and right
        self._smooth_waveform_channel(left_samples, "Left")
        self._smooth_waveform_channel(right_samples, "Right")

        return self._build_horizontal_grid("Left"), self._build_horizontal_grid("Right")

    def _smooth_waveform_channel(self, samples, side):
        """Smooth the waveform for a single channel"""
        smooth_buffer = self.left_horizontal_smooth if side == "Left" else self.right_horizontal_smooth
        
        if len(samples) == 0:
            for y in range(9):
                smooth_buffer[y] *= 0.75
            return

        step = max(1, len(samples) // 9)
        for y in range(9):
            start_idx = y * step
            end_idx = min(start_idx + step, len(samples))
            segment = samples[start_idx:end_idx]

            if len(segment) == 0:
                raw_amp = 0.0
            else:
                peak = np.max(np.abs(segment))
                raw_amp = peak / 32768.0

            # Apply gain
            raw_amp = min(raw_amp * self.waveform_gain, 1.0)

            # Tapering Envelope
            envelope = math.sin(math.pi * y / 8) ** 1.3
            raw_amp *= (0.1 + 0.9 * envelope)

            # Exponential decay smoothing
            if raw_amp > smooth_buffer[y]:
                smooth_buffer[y] = smooth_buffer[y] * 0.15 + raw_amp * 0.85
            else:
                smooth_buffer[y] = smooth_buffer[y] * 0.72 + raw_amp * 0.28
                
            # Noise Gate
            if smooth_buffer[y] < self.noise_gate:
                smooth_buffer[y] = 0.0

    def _build_horizontal_grid(self, side):
        """Build symmetric horizontal mirror grid map based on smooth amplitude buffer"""
        grid = [[False] * 34 for _ in range(9)]
        smooth_buffer = self.left_horizontal_smooth if side == "Left" else self.right_horizontal_smooth

        for y in range(9):
            amplitude = smooth_buffer[y]
            spread = int(amplitude * 16.5)
            spread = min(spread, 16)

            if amplitude > self.noise_gate:
                if self.waveform_mirror_type == "Edges":
                    # Edge Mirror - extend inward from column 0 and 33
                    grid[y][0] = True
                    grid[y][33] = True
                    for d in range(1, spread + 1):
                        if d <= 16:
                            grid[y][d] = True
                        if 33 - d >= 17:
                            grid[y][33 - d] = True
                else:
                    # Center Mirror - extend outward from column 16 and 17
                    grid[y][16] = True
                    grid[y][17] = True
                    for d in range(1, spread + 1):
                        if 16 - d >= 0:
                            grid[y][16 - d] = True
                        if 17 + d <= 33:
                            grid[y][17 + d] = True

        return grid

    def _process_vertical_spectrum(self, data):
        """
        Vertical multi-channel spectrum analyzer (Vertical Spectrum Analyzer - FFT)
        Supports stereo separation: Left Panel displays left channel, Right Panel displays right channel.
        """
        if not data or len(data) == 0:
            for y in range(9):
                self.left_spectrum_smooth[y] *= 0.8
                self.right_spectrum_smooth[y] *= 0.8
                self.left_spectrum_peaks[y] = max(0.0, self.left_spectrum_peaks[y] - 0.65)
                self.right_spectrum_peaks[y] = max(0.0, self.right_spectrum_peaks[y] - 0.65)
            return self._build_spectrum_grid("Left"), self._build_spectrum_grid("Right")

        samples_arr = np.frombuffer(data, dtype=np.int16).astype(np.float32)
        channels = self.audio_stream._channels if self.audio_stream else 2

        # Track recent volume peak (AGC algorithm)
        if len(samples_arr) > 0:
            frame_max_amp = np.max(np.abs(samples_arr)) / 32768.0
            
            if frame_max_amp > self.recent_max_amp:
                self.recent_max_amp = self.recent_max_amp * 0.15 + frame_max_amp * 0.85
            else:
                self.recent_max_amp = self.recent_max_amp * 0.995 + frame_max_amp * 0.005
                
            self.recent_max_amp = max(self.recent_max_amp, 0.018)
            
            if self.auto_gain_enabled:
                target_gain = 0.85 / self.recent_max_amp
                target_gain = max(0.2, min(target_gain, 6.0))
                self.waveform_gain = self.waveform_gain * 0.92 + target_gain * 0.08

        # Stereo separation
        if channels >= 2:
            num_frames = len(samples_arr) // channels
            reshaped = samples_arr[:num_frames * channels].reshape(-1, channels)
            if self.stereo_separation:
                left_samples = reshaped[:, 0]
                right_samples = reshaped[:, 1]
            else:
                # Downmix to mono by averaging channels
                mono_samples = np.mean(reshaped, axis=1)
                left_samples = mono_samples
                right_samples = mono_samples
        else:
            left_samples = samples_arr
            right_samples = samples_arr

        # Process spectrum analysis for left and right channels respectively
        self._analyze_spectrum_channel(left_samples, "Left")
        self._analyze_spectrum_channel(right_samples, "Right")

        return self._build_spectrum_grid("Left"), self._build_spectrum_grid("Right")

    def _analyze_spectrum_channel(self, samples, side):
        """Perform FFT spectrum analysis and smoothing for a single channel"""
        smooth_buffer = self.left_spectrum_smooth if side == "Left" else self.right_spectrum_smooth
        peaks_buffer = self.left_spectrum_peaks if side == "Left" else self.right_spectrum_peaks
        peak_hold_buffer = self.left_spectrum_peak_hold if side == "Left" else self.right_spectrum_peak_hold
        
        if len(samples) == 0:
            for y in range(9):
                smooth_buffer[y] *= 0.8
                peaks_buffer[y] = max(0.0, peaks_buffer[y] - 0.65)
            return

        # Apply Hanning Window to avoid spectral leakage
        window = np.hanning(len(samples))
        fft_complex = np.fft.rfft(samples * window)
        fft_mag = np.abs(fft_complex)

        # Logarithmic frequency division, merging into 9 bands
        bin_edges = np.logspace(0, np.log10(len(fft_mag) - 1), 10, dtype=int)
        
        for y in range(9):
            start_bin = bin_edges[y]
            end_bin = bin_edges[y+1]
            if start_bin >= end_bin:
                end_bin = start_bin + 1
            
            band_mag = np.mean(fft_mag[start_bin:end_bin])
            
            # Logarithmic power compression and apply gain and compensation
            norm_mag = band_mag / (32768.0 * len(samples))
            norm_mag = norm_mag * self.waveform_gain * 25.0
            norm_mag = np.power(norm_mag, 0.65)
            norm_mag = min(norm_mag, 1.0)
            
            # Introduce high frequency equal loudness compensation factor
            compensation = 1.0 + (y ** 1.3) * 0.18
            norm_mag = min(norm_mag * compensation, 1.0)

            # Exponential smoothing
            if norm_mag > smooth_buffer[y]:
                smooth_buffer[y] = smooth_buffer[y] * 0.08 + norm_mag * 0.92
            else:
                smooth_buffer[y] = smooth_buffer[y] * 0.72 + norm_mag * 0.28
                
            if smooth_buffer[y] < self.noise_gate:
                smooth_buffer[y] = 0.0

        # Calculate gravity decay for peak points
        for y in range(9):
            current_h = smooth_buffer[y] * 33.0
            
            if current_h >= peaks_buffer[y]:
                peaks_buffer[y] = current_h
                peak_hold_buffer[y] = 6
            else:
                if peak_hold_buffer[y] > 0:
                    peak_hold_buffer[y] -= 1
                else:
                    peaks_buffer[y] = max(current_h, peaks_buffer[y] - 0.65)
                    
            peaks_buffer[y] = max(0.0, min(peaks_buffer[y], 33.0))

    def _apply_flips(self, grid, side):
        """Apply vertical and horizontal flip settings to ensure correct physical module display direction"""
        grid_copy = [row[:] for row in grid]
        if side == "Left":
            if self.left_flip_v:
                for y in range(9):
                    grid_copy[y] = grid_copy[y][::-1]
            if self.left_flip_h:
                grid_copy = grid_copy[::-1]
        else:
            if self.right_flip_v:
                for y in range(9):
                    grid_copy[y] = grid_copy[y][::-1]
            if self.right_flip_h:
                grid_copy = grid_copy[::-1]
        return grid_copy

    def _build_spectrum_grid(self, side):
        """Build 9x34 grid map based on smooth spectrum and floating peak points"""
        grid = [[False] * 34 for _ in range(9)]
        smooth_buffer = self.left_spectrum_smooth if side == "Left" else self.right_spectrum_smooth
        peaks_buffer = self.left_spectrum_peaks if side == "Left" else self.right_spectrum_peaks

        for y in range(9):
            height = int(smooth_buffer[y] * 33.0)
            height = max(0, min(height, 33))

            # Light up spectrum columns from bottom (x=33)
            for x in range(34 - height, 34):
                grid[y][x] = True

            # Light up floating peak points
            if self.show_spectrum_peaks:
                peak_h = peaks_buffer[y]
                if peak_h > 0.1:
                    peak_idx = int(round(33 - peak_h))
                    if 0 <= peak_idx <= 33:
                        grid[y][peak_idx] = True

        return self._apply_flips(grid, side)

    def _build_system_status_grid(self, side):
        """Build system status grid based on CPU, GPU, RAM, Disk %"""
        grid = [[False] * 34 for _ in range(9)]
        
        # Letter C (CPU), G (GPU), R (RAM), D (Disk) pixel dictionary
        # 4x5 pixel size: rendered inside x=0..4, y_offset
        letters = {
            "C": [
                [0, 1, 2, 3], # x=0
                [0],          # x=1
                [0],          # x=2
                [0],          # x=3
                [0, 1, 2, 3]  # x=4
            ],
            "G": [
                [0, 1, 2, 3],
                [0],
                [0, 2, 3],
                [0, 3],
                [0, 1, 2, 3]
            ],
            "R": [
                [0, 1, 2],
                [0, 3],
                [0, 1, 2],
                [0, 2],
                [0, 3]
            ],
            "D": [
                [0, 1, 2],
                [0, 3],
                [0, 3],
                [0, 3],
                [0, 1, 2]
            ]
        }

        # 1. Determine indicators, smooth values and peak points for left/right
        # Check if horizontal flip is active - if so, swap top/bottom bar assignments
        # because flip_h reverses rows, so we pre-swap to compensate
        flip_h = self.left_flip_h if side == "Left" else self.right_flip_h
        
        if side == "Left":
            if flip_h:
                # Pre-swap: GPU goes to top (y=0..3), CPU to bottom (y=5..8)
                # After flip_h reversal, CPU ends up on top matching "C", GPU on bottom matching "G"
                top_smooth = self.sys_gpu_smooth
                top_peak = self.sys_gpu_peak
                bottom_smooth = self.sys_cpu_smooth
                bottom_peak = self.sys_cpu_peak
            else:
                top_smooth = self.sys_cpu_smooth
                top_peak = self.sys_cpu_peak
                bottom_smooth = self.sys_gpu_smooth
                bottom_peak = self.sys_gpu_peak
            left_letter = "C"
            right_letter = "G"
        else:
            if flip_h:
                top_smooth = self.sys_disk_smooth
                top_peak = self.sys_disk_peak
                bottom_smooth = self.sys_ram_smooth
                bottom_peak = self.sys_ram_peak
            else:
                top_smooth = self.sys_ram_smooth
                top_peak = self.sys_ram_peak
                bottom_smooth = self.sys_disk_smooth
                bottom_peak = self.sys_disk_peak
            left_letter = "R"
            right_letter = "D"

        # 2. Render top progress bar (y: 0-3, x: 6-33, max 28 pixels)
        top_h = int(top_smooth * 28 / 100.0)
        top_h = max(0, min(top_h, 28))
        for y in range(4):
            for x in range(34 - top_h, 34):
                grid[y][x] = True

        # Render floating peak point (x: 6-33)
        if self.show_spectrum_peaks:
            top_peak_idx = int(round(33 - top_peak * 27 / 100.0))
            if 6 <= top_peak_idx <= 33:
                for y in range(4):
                    grid[y][top_peak_idx] = True

        # 3. Render bottom progress bar (y: 5-8, x: 6-33, max 28 pixels)
        bottom_h = int(bottom_smooth * 28 / 100.0)
        bottom_h = max(0, min(bottom_h, 28))
        for y in range(5, 9):
            for x in range(34 - bottom_h, 34):
                grid[y][x] = True

        # Render floating peak point (x: 6-33)
        if self.show_spectrum_peaks:
            bottom_peak_idx = int(round(33 - bottom_peak * 27 / 100.0))
            if 6 <= bottom_peak_idx <= 33:
                for y in range(5, 9):
                    grid[y][bottom_peak_idx] = True

        # 4. Apply geometric correction flips to progress bars FIRST
        grid = self._apply_flips(grid, side)

        # 5. Overlay letter headers AFTER flipping so they are never mirrored
        for x_offset, y_indices in enumerate(letters[left_letter]):
            for y_offset in y_indices:
                grid[y_offset][x_offset] = True

        for x_offset, y_indices in enumerate(letters[right_letter]):
            for y_offset in y_indices:
                grid[y_offset + 5][x_offset] = True

        return grid

    def _loop(self):
        """Animation rendering and Keep-Alive main loop (Supports independent left/right panel rendering)"""
        last_keep_alive = 0
        last_mode = None
        
        try:
            while self.running:
                current_mode = self.mode
                
                # Thread-safe audio state switching
                if current_mode != last_mode:
                    was_audio = last_mode in ("Horizontal Waveform", "Vertical Spectrum")
                    is_audio = current_mode in ("Horizontal Waveform", "Vertical Spectrum")
                    if was_audio and not is_audio:
                        self.stop_audio()
                    elif not was_audio and is_audio:
                        self.start_audio()
                    last_mode = current_mode
                    
                current_time = time.time()
                
                if current_mode == "All On":
                    # In All On mode, force resending every 30s to prevent sleep
                    if current_time - last_keep_alive > 30.0:
                        self._send_all_on()
                        last_keep_alive = current_time
                    time.sleep(0.1)
                    
                elif current_mode == "Twinkling Stars":
                    left_grid = self._update_stars_frame(side="Left")
                    right_grid = self._update_stars_frame(side="Right")
                    self.controller.draw_dual_frame(left_grid, right_grid)
                    # Twinkle at ~10 FPS
                    time.sleep(0.1)
                    
                elif current_mode == "Horizontal Waveform":
                    if self.audio_stream:
                        try:
                            try:
                                avail = self.audio_stream.get_read_available()
                            except Exception:
                                avail = 0
                            
                            if avail < 512:
                                # Not enough frames available, feed silent data to let it decay smoothly without blocking
                                channels = self.audio_stream._channels if self.audio_stream else 2
                                data = bytes(512 * channels * 2)
                                time.sleep(0.025)
                            else:
                                data = self.audio_stream.read(512, exception_on_overflow=False)
                                
                            left_grid, right_grid = self._process_horizontal_wave(data)
                            self.controller.draw_dual_frame(left_grid, right_grid)
                            time.sleep(0.025)  # Cap at ~40 FPS to reduce CPU and serial buffer pressure
                        except Exception as e:
                            time.sleep(0.01)
                    else:
                        # Show center flat line when no audio stream
                        left_grid = [[False] * 34 for _ in range(9)]
                        right_grid = [[False] * 34 for _ in range(9)]
                        for y in range(9):
                            left_grid[y][16] = True
                            left_grid[y][17] = True
                            right_grid[y][16] = True
                            right_grid[y][17] = True
                        self.controller.draw_dual_frame(left_grid, right_grid)
                        time.sleep(0.1)
                        
                elif current_mode == "Vertical Spectrum":
                    if self.audio_stream:
                        try:
                            try:
                                avail = self.audio_stream.get_read_available()
                            except Exception:
                                avail = 0
                            
                            if avail < 512:
                                # Not enough frames available, feed silent data to let it decay smoothly without blocking
                                channels = self.audio_stream._channels if self.audio_stream else 2
                                data = bytes(512 * channels * 2)
                                time.sleep(0.025)
                            else:
                                data = self.audio_stream.read(512, exception_on_overflow=False)
                                
                            left_grid, right_grid = self._process_vertical_spectrum(data)
                            self.controller.draw_dual_frame(left_grid, right_grid)
                            time.sleep(0.025)  # Cap at ~40 FPS to reduce CPU and serial buffer pressure
                        except Exception as e:
                            time.sleep(0.01)
                    else:
                        # Show all dark when no audio stream
                        left_grid = [[False] * 34 for _ in range(9)]
                        right_grid = [[False] * 34 for _ in range(9)]
                        self.controller.draw_dual_frame(left_grid, right_grid)
                        time.sleep(0.1)
                        
                elif current_mode == "System Status":
                    # 30 FPS hydraulic smooth interpolation
                    self.sys_cpu_smooth = self.sys_cpu_smooth * 0.90 + self.sys_cpu_percent * 0.10
                    self.sys_gpu_smooth = self.sys_gpu_smooth * 0.90 + self.sys_gpu_percent * 0.10
                    self.sys_ram_smooth = self.sys_ram_smooth * 0.90 + self.sys_ram_percent * 0.10
                    self.sys_disk_smooth = self.sys_disk_smooth * 0.90 + self.sys_disk_percent * 0.10

                    # Independent peak hold and decay
                    # CPU peak
                    if self.sys_cpu_smooth >= self.sys_cpu_peak:
                        self.sys_cpu_peak = self.sys_cpu_smooth
                        self.sys_cpu_peak_hold = 30
                    else:
                        if self.sys_cpu_peak_hold > 0:
                            self.sys_cpu_peak_hold -= 1
                        else:
                            self.sys_cpu_peak = max(self.sys_cpu_smooth, self.sys_cpu_peak - 0.4)

                    # GPU peak
                    if self.sys_gpu_smooth >= self.sys_gpu_peak:
                        self.sys_gpu_peak = self.sys_gpu_smooth
                        self.sys_gpu_peak_hold = 30
                    else:
                        if self.sys_gpu_peak_hold > 0:
                            self.sys_gpu_peak_hold -= 1
                        else:
                            self.sys_gpu_peak = max(self.sys_gpu_smooth, self.sys_gpu_peak - 0.4)

                    # RAM peak
                    if self.sys_ram_smooth >= self.sys_ram_peak:
                        self.sys_ram_peak = self.sys_ram_smooth
                        self.sys_ram_peak_hold = 30
                    else:
                        if self.sys_ram_peak_hold > 0:
                            self.sys_ram_peak_hold -= 1
                        else:
                            self.sys_ram_peak = max(self.sys_ram_smooth, self.sys_ram_peak - 0.4)

                    # Disk peak
                    if self.sys_disk_smooth >= self.sys_disk_peak:
                        self.sys_disk_peak = self.sys_disk_smooth
                        self.sys_disk_peak_hold = 30
                    else:
                        if self.sys_disk_peak_hold > 0:
                            self.sys_disk_peak_hold -= 1
                        else:
                            self.sys_disk_peak = max(self.sys_disk_smooth, self.sys_disk_peak - 0.4)

                    # Draw grid and send to left/right panels
                    left_grid = self._build_system_status_grid("Left")
                    right_grid = self._build_system_status_grid("Right")
                    self.controller.draw_dual_frame(left_grid, right_grid)
                    # Jump with ~30 FPS fluid smoothness
                    time.sleep(0.033)

                else:
                    # Off mode or other custom states: keep dark and send Keep-Alive
                    if current_time - last_keep_alive > 30.0:
                        self.controller.clear_all()
                        last_keep_alive = current_time
                    time.sleep(0.1)
        finally:
            self.stop_audio()

# ==============================================================================
# 5. System Tray UI Control & Pillow Icon Generation
# ==============================================================================
def create_glowing_icon():
    """Use Pillow to dynamically draw refined high-quality system tray matrix ring icon"""
    # Create 64x64 transparent background icon
    image = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    
    # Draw white outer ring
    draw.ellipse((4, 4, 60, 60), outline=(255, 255, 255, 255), width=4)
    
    # Draw 3x3 Cyan glowing dots in the center
    for y in range(3):
        for x in range(3):
            cx = 32 + (x - 1) * 12
            cy = 32 + (y - 1) * 12
            draw.ellipse((cx - 4, cy - 4, cx + 4, cy + 4), fill=(0, 220, 255, 255))
            
    return image

def setup_tray(controller, engine):
    """Configure and run Windows system tray icon"""
    
    # Create menu options and state synchronization
    def on_mode_change(mode_name):
        return lambda icon, item: engine.set_mode(mode_name)

    def on_density_change(density_val):
        return lambda icon, item: engine.set_density(density_val)

    def on_wavegain_change(gain_val):
        return lambda icon, item: engine.set_waveform_gain(gain_val)

    def on_autogain_toggle(icon, item):
        engine.set_auto_gain_enabled(not engine.auto_gain_enabled)

    def on_brightness_change(brightness_val):
        return lambda icon, item: engine.set_brightness(brightness_val)

    def is_mode_checked(mode_name):
        return lambda item: engine.mode == mode_name

    def is_density_checked(density_val):
        return lambda item: engine.star_density == density_val

    def is_wavegain_checked(gain_val):
        return lambda item: abs(engine.manual_waveform_gain - gain_val) < 0.05

    def is_autogain_checked(item):
        return engine.auto_gain_enabled

    def is_brightness_checked(brightness_val):
        return lambda item: engine.brightness == brightness_val

    def reconnect_devices(icon, item):
        def on_reconnect():
            controller.set_brightness(engine.brightness)
            if engine.mode == "All On":
                engine._send_all_on()
        controller.connect(on_connect_cb=on_reconnect)

    def get_device_status_text(item):
        count = len(controller.serial_connections)
        if count == 0:
            return "Device Status: No hardware detected (Emulator)"
        else:
            return f"Device Status: {count} modules synchronized"

    def exit_app(icon, item):
        print("Releasing resources...")
        icon.stop()
        engine.stop()
        controller.clear_all()
        controller.close()
        
        # Close emulator main loop (thread-safe)
        if controller.mock_window:
            try:
                controller.mock_window.root.after(0, controller.mock_window.root.destroy)
            except:
                pass
        
        # Delay to let resources release and terminate process
        time.sleep(0.5)
        os._exit(0)

    def show_window(icon, item):
        """Restore and show emulator window from system tray"""
        if controller.mock_window:
            controller.mock_window.root.after(0, controller.mock_window.show_window)

    def on_flash_left(icon, item):
        controller.flash_panel("Left")

    def on_flash_right(icon, item):
        controller.flash_panel("Right")

    def on_swap_ports(icon, item):
        controller.swap_ports()

    def on_show_peaks_toggle(icon, item):
        engine.set_show_spectrum_peaks(not engine.show_spectrum_peaks)

    def is_show_peaks_checked(item):
        return engine.show_spectrum_peaks

    def rescan_audio_devices_tray(icon, item):
        engine.rescan_audio_devices()

    menu = (
        item("Show Control Panel", show_window, default=True),
        item("Select Mode", pystray.Menu(
            item("All On (All On)", on_mode_change("All On"), checked=is_mode_checked("All On"), radio=True),
            item("System Status (System Status)", on_mode_change("System Status"), checked=is_mode_checked("System Status"), radio=True),
            item("Classic Spectrum", on_mode_change("Vertical Spectrum"), checked=is_mode_checked("Vertical Spectrum"), radio=True),
            item("Mirror Wave", on_mode_change("Horizontal Waveform"), checked=is_mode_checked("Horizontal Waveform"), radio=True),
            item("Stars", on_mode_change("Twinkling Stars"), checked=is_mode_checked("Twinkling Stars"), radio=True),
            item("All Off", on_mode_change("Off"), checked=is_mode_checked("Off"), radio=True)
        )),
        item("Brightness", pystray.Menu(
            item("10%", on_brightness_change(25), checked=is_brightness_checked(25), radio=True),
            item("25%", on_brightness_change(64), checked=is_brightness_checked(64), radio=True),
            item("50%", on_brightness_change(128), checked=is_brightness_checked(128), radio=True),
            item("75%", on_brightness_change(192), checked=is_brightness_checked(192), radio=True),
            item("100%", on_brightness_change(255), checked=is_brightness_checked(255), radio=True)
        )),
        item("Rescan and Reconnect", reconnect_devices),
        item("Rescan Audio Devices", rescan_audio_devices_tray),
        item("Swap Left/Right Panels", on_swap_ports),
        item("Exit", exit_app)
    )

    icon = pystray.Icon(
        name="fw_led_matrix_ctrl",
        icon=create_glowing_icon(),
        title="Framework 16 LED Matrix Test",
        menu=pystray.Menu(*menu)
    )
    
    return icon

# ==============================================================================
# 6. Main Program Execution Logic and Entry Point
# ==============================================================================
def main():
    # Create controller and animation engine
    controller = LEDMatrixController()
    engine = AnimationEngine(controller)
    
    # Async connect all detected LED matrix modules
    def on_initial_connect():
        controller.set_brightness(engine.brightness)
        if engine.mode == "All On":
            engine._send_all_on()
            
    controller.connect(on_connect_cb=on_initial_connect)
    
    # Start animation engine
    engine.start()

    # Start System Tray icon in background thread
    icon = setup_tray(controller, engine)
    
    # Create system tray thread
    tray_thread = threading.Thread(target=icon.run)
    tray_thread.daemon = True
    tray_thread.start()
    
    # Check if GUI emulator mode is needed
    # If --mock parameter passed or no physical serial ports found, start Tkinter Mock window
    should_use_mock = ("--mock" in sys.argv) or controller.use_mock
    
    if should_use_mock:
        print("Starting matrix Mock visualization emulator window...")
        controller.mock_window = MockMatrixWindow(controller, engine)
        # Sync current brightness to emulator
        controller.mock_window.brightness = engine.brightness / 255.0
        
        # Main thread runs Tkinter event loop (blocking)
        try:
            controller.mock_window.root.mainloop()
        except KeyboardInterrupt:
            pass
        finally:
            print("Emulator window closed. Exiting daemon...")
            icon.stop()
            engine.stop()
            controller.clear_all()
            controller.close()
            # Ensure complete shutdown and release threads
            os._exit(0)
    else:
        print("Daemon started and running in system tray background.")
        # Sleep main thread when no Mock mode
        try:
            while True:
                time.sleep(1.0)
        except (KeyboardInterrupt, SystemExit):
            print("Exiting daemon...")
            icon.stop()
            engine.stop()
            controller.clear_all()
            controller.close()
            os._exit(0)

if __name__ == "__main__":
    main()
