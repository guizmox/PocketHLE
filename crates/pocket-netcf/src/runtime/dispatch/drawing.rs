use super::*;
impl<'image> Startup<'image> {
    pub(super) fn drawing_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        if kind == Some(("System.Drawing", "Graphics")) {
            return self.draw_surface(machine, member, args);
        }
        let text: Option<String> = match (kind, member, args) {
            (
                Some(("System.Windows.Forms", "Control")),
                Some("get_Font"),
                [Value::Reference(_)],
            ) => return Ok(Handled(Some(Value::Font))),
            (Some(("System.Drawing", "Font")), Some("get_Name"), [Value::Font]) => {
                Some("Tahoma".into())
            }
            (Some(("System.Drawing", "Font")), Some("get_Name"), [Value::Reference(id)]) => {
                return Ok(Handled(Some(
                    self.forms.font_family(*id).ok_or(vm::Fault::Reference)?,
                )));
            }
            (
                Some(("System.Drawing", "SolidBrush" | "Pen")),
                Some(".ctor"),
                [Value::Reference(id), Value::Int(color), width @ ..],
            ) if width.is_empty()
                || (kind == Some(("System.Drawing", "Pen"))
                    && matches!(width, [Value::Float(_)])) =>
            {
                if let [Value::Float(bits)] = width {
                    let width = f32::from_bits(*bits);
                    if !width.is_finite() || width < 0.0 {
                        return Err(vm::Fault::ManagedException);
                    }
                    self.pen_widths
                        .insert(*id, width.round().clamp(1.0, 2048.0) as u32);
                }
                let color = pocket_kernel::framebuffer::pack_rgb565(
                    (*color >> 16) as u8,
                    (*color >> 8) as u8,
                    *color as u8,
                );
                self.drawing_colors.insert(*id, color);
                return Ok(Handled(None));
            }
            _ => None,
        };
        self.intern_result(text)
    }

    fn draw_surface(
        &mut self,
        machine: &vm::Machine,
        member: Option<&str>,
        args: &[Value],
    ) -> Dispatch {
        match (member, args) {
            (
                Some("DrawString"),
                [Value::DrawingSurface(target), text, Value::Reference(font), Value::Reference(brush), Value::Float(x), Value::Float(y)],
            ) => {
                let text: Vec<_> = self
                    .resolve_string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .encode_utf16()
                    .collect();
                let color = *self.drawing_colors.get(brush).ok_or(vm::Fault::Reference)?;
                let font = self.forms.render_font(*font).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                let bounds = [0, 0, bitmap.width as i32, bitmap.height as i32];
                pocket_kernel::text::layout(Some(&font), &text).draw(
                    &mut pocket_kernel::gdi::Surface::Screen(bitmap),
                    f32::from_bits(*x) as i32,
                    f32::from_bits(*y) as i32,
                    color,
                    bounds,
                );
                Ok(Handled(None))
            }
            (
                Some("DrawPolygon"),
                [Value::DrawingSurface(target), Value::Reference(pen), array],
            ) => {
                let color = *self.drawing_colors.get(pen).ok_or(vm::Fault::Reference)?;
                let points = machine.array(*array).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                if let Some(last) = points.last() {
                    let mut surface = pocket_kernel::gdi::Surface::Screen(bitmap);
                    for (from, to) in std::iter::once(last).chain(points).zip(points) {
                        let (Value::Point(x, y), Value::Point(u, v)) = (*from, *to) else {
                            return Err(vm::Fault::InvalidSignature);
                        };
                        surface.line(
                            (x, y),
                            (u, v),
                            color,
                            self.pen_widths.get(pen).copied().unwrap_or(1),
                        );
                    }
                }
                Ok(Handled(None))
            }
            (
                Some("DrawImage"),
                [Value::DrawingSurface(target), Value::Image(image), Value::Int(x), Value::Int(y)],
            ) => {
                self.forms
                    .draw_resource(*target, *image, *x, *y)
                    .ok_or(vm::Fault::Reference)?;
                Ok(Handled(None))
            }
            (
                Some("FillEllipse" | "FillRectangle"),
                [Value::DrawingSurface(target), Value::Reference(brush), Value::Int(x), Value::Int(y), Value::Int(w), Value::Int(h)],
            ) => {
                let color = *self.drawing_colors.get(brush).ok_or(vm::Fault::Reference)?;
                let bitmap = self.forms.bitmap_mut(*target).ok_or(vm::Fault::Reference)?;
                if member == Some("FillEllipse") {
                    pocket_kernel::gdi::Surface::Screen(bitmap).ellipse(
                        [*x, *y, x.saturating_add(*w), y.saturating_add(*h)],
                        Some(color),
                        None,
                    );
                } else {
                    bitmap.fill_rect(*x, *y, *w, *h, color);
                }
                Ok(Handled(None))
            }
            _ => Ok(Miss),
        }
    }
    pub(super) fn resources_call(
        &mut self,
        _machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        match (kind, member, args) {
            (
                Some(("System.Drawing", "Bitmap")),
                Some(".ctor"),
                [Value::Reference(id), Value::Int(w), Value::Int(h)],
            ) => {
                if !(1..=2048).contains(w) || !(1..=2048).contains(h) {
                    return Err(vm::Fault::InvalidSignature);
                }
                self.forms.set_bitmap(*id, *w as u32, *h as u32);
                return Ok(Handled(None));
            }
            (Some(("System.Drawing", "Graphics")), Some("FromImage"), [Value::Reference(id)]) => {
                return Ok(Handled(Some(Value::DrawingSurface(*id))));
            }
            (
                Some(("CompassHTC", "HTCCompass")),
                Some(".ctor" | "Start" | "Stop"),
                [Value::Reference(_)],
            ) => return Ok(Handled(None)),
            (Some(("CompassHTC", "HTCCompass")), Some("get_Angle"), [Value::Reference(_)]) => {
                return Ok(Handled(Some(Value::Double(
                    self.sensors.tilt_heading().to_bits(),
                ))))
            }
            (
                Some(("System.ComponentModel", "ComponentResourceManager")),
                Some(".ctor"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                self.resource_types.insert(*id, *ty);
                return Ok(Handled(None));
            }
            (
                Some(("System.Resources", "ResourceManager")),
                Some("GetObject"),
                [Value::Reference(id), key],
            ) => {
                let key = string(*key).ok_or(vm::Fault::Reference)?;
                let ty = *self.resource_types.get(id).ok_or(vm::Fault::Reference)?;
                let name = self
                    .assembly
                    .resource_type_name(ty)
                    .ok_or(vm::Fault::InvalidSignature)?;
                let Some(image) = self
                    .assembly
                    .resource(&name)
                    .and_then(|bytes| crate::resources::image(bytes, &key))
                else {
                    return Ok(Handled(Some(Value::Null)));
                };
                return Ok(Handled(Some(Value::Image(self.forms.add_image(image)))));
            }
            _ => Ok(Miss),
        }
    }

    pub(super) fn forms_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        if let (
            Some((
                "System.Windows.Forms",
                class @ ("Form" | "ScrollableControl" | "Panel" | "Label" | "Button" | "CheckBox"
                | "ComboBox" | "Timer" | "MenuItem" | "MainMenu" | "Control" | "Menu"
                | "TreeView" | "Splitter" | "ContextMenu" | "ContainerControl"
                | "ListControl" | "PictureBox"),
            )),
            Some(name),
        )
        | (
            Some(("", class @ ("ControlCollection" | "ObjectCollection" | "MenuItemCollection"))),
            Some(name),
        ) = (kind, member)
        {
            if let Some(result) = self.forms.call(machine, class, name, args) {
                return Ok(Handled(result));
            }
        }
        Ok(Miss)
    }

    pub(super) fn drawing_values(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        if kind == Some(("System.Drawing", "Point")) {
            use vm::Value::{Int, Null, Point};
            match (member, args) {
                (Some("set_X" | "set_Y"), [address, Int(value)]) => {
                    let (x, y) = match machine.read_address(*address) {
                        Some(Point(x, y)) => (x, y),
                        Some(Null) => (0, 0),
                        _ => return Err(vm::Fault::Reference),
                    };
                    let value = if member == Some("set_X") {
                        Point(*value, y)
                    } else {
                        Point(x, *value)
                    };
                    machine.write_address(*address, value)?;
                    return Ok(Handled(None));
                }
                (Some("get_X" | "get_Y"), [address]) => {
                    if let Some(Point(x, y)) = machine.read_address(*address) {
                        return Ok(Handled(Some(Int(if member == Some("get_X") {
                            x
                        } else {
                            y
                        }))));
                    }
                }
                _ => {}
            }
        }
        if let (Some(("System.Drawing", "Rectangle")), Some(member), [address]) =
            (kind, member, args)
        {
            if let Some(vm::Value::Rectangle(x, y, w, h)) = machine.read_address(*address) {
                let value = match member {
                    "get_X" | "get_Left" => Some(x),
                    "get_Y" | "get_Top" => Some(y),
                    "get_Width" => Some(w),
                    "get_Height" => Some(h),
                    _ => None,
                };
                if let Some(value) = value {
                    return Ok(Handled(Some(vm::Value::Int(value))));
                }
            }
        }
        if let (
            Some(("System.Drawing", "Size")),
            Some(member @ ("get_Width" | "get_Height")),
            [address],
        ) = (kind, member, args)
        {
            if let Some(vm::Value::Size(w, h)) = machine.read_address(*address) {
                return Ok(Handled(Some(vm::Value::Int(if member == "get_Width" {
                    w
                } else {
                    h
                }))));
            }
        }
        if kind == Some(("System.Drawing", "Font"))
            && member == Some(".ctor")
            && self.forms.font(args).is_some()
        {
            return Ok(Handled(None));
        }
        if kind == Some(("System.Drawing", "Color")) {
            return Self::drawing_color(member, args);
        }
        Ok(Miss)
    }
    fn drawing_color(member: Option<&str>, args: &[Value]) -> Dispatch {
        if args.is_empty() {
            if let Some(color) = match member {
                Some("get_DarkTurquoise") => Some(0xff00ced1u32),
                Some("get_DarkGray") => Some(0xffa9a9a9u32),
                Some("get_DarkGreen") => Some(0xff006400u32),
                Some("get_Green") => Some(0xff008000u32),
                Some("get_MediumBlue") => Some(0xff0000cdu32),
                Some("get_Purple") => Some(0xff800080u32),
                Some("get_SkyBlue") => Some(0xff87ceebu32),
                Some("get_Red") => Some(0xffff0000u32),
                Some("get_Gray") => Some(0xff808080u32),
                Some("get_Blue") => Some(0xff0000ffu32),
                Some("get_DarkGoldenrod") => Some(0xffb8860bu32),
                Some("get_MediumOrchid") => Some(0xffba55d3u32),
                Some("get_CornflowerBlue") => Some(0xff6495edu32),
                Some("get_Cornsilk") => Some(0xfffff8dcu32),
                Some("get_Gold") => Some(0xffff_d700u32),
                Some("get_Wheat") => Some(0xfff5deb3u32),
                Some("get_White") => Some(0xffff_ffffu32),
                Some("get_Black") => Some(0xff00_0000u32),
                _ => None,
            } {
                return Ok(Handled(Some(vm::Value::Int(color as i32))));
            }
        }
        if member == Some("FromArgb") {
            use vm::Value::Int;
            let component = |value: i32| (0..=255).contains(&value);
            match args {
                [Int(argb)] => return Ok(Handled(Some(Int(*argb)))),
                [Int(red), Int(green), Int(blue)]
                    if [*red, *green, *blue].into_iter().all(component) =>
                {
                    return Ok(Handled(Some(Int((-1 << 24)
                        | (red << 16)
                        | (green << 8)
                        | blue))));
                }
                [Int(alpha), Int(red), Int(green), Int(blue)]
                    if [*alpha, *red, *green, *blue].into_iter().all(component) =>
                {
                    return Ok(Handled(Some(Int((alpha << 24)
                        | (red << 16)
                        | (green << 8)
                        | blue))));
                }
                _ => {}
            }
        }

        Ok(Miss)
    }
}
