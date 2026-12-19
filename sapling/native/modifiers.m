#import "list_helpers.h"
#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

#import <objc/runtime.h>

static const void *const kPressTargetKey = (const void *)&kPressTargetKey;
static const void *const kDoubleClickTargetKey = (const void *)&kDoubleClickTargetKey;
static const void *const kPressRecognizerKey = (const void *)&kPressRecognizerKey;
static const void *const kDoubleClickRecognizerKey = (const void *)&kDoubleClickRecognizerKey;
static const void *const kWidthConstraintKey = (const void *)&kWidthConstraintKey;
static const void *const kHeightConstraintKey = (const void *)&kHeightConstraintKey;
static const void *const kExpandTokenKey = (const void *)&kExpandTokenKey;
static const void *const kMenuTargetsKey = (const void *)&kMenuTargetsKey;

BOOL SPLInternalConfigureStackHandlers(NSView *view, int32_t kind, uint64_t handler);

void SPLViewSetHidden(int64_t handle, bool hidden) {
  NSView *view = SPLResolveView(handle);
  if (view != nil) {
    BOOL wantHidden = hidden ? YES : NO;
    if (view.hidden != wantHidden) {
      view.hidden = wantHidden;
    }
  }
}

static void SetSurfaceVisible(NSView *view, BOOL visible, NSTimeInterval enterDur,
                              NSTimeInterval exitDur, CGFloat enterScale, CGFloat enterDyDown,
                              CGFloat exitScale, CGFloat exitDyDown) {
  if (view == nil) {
    return;
  }
  uint64_t nextToken = [objc_getAssociatedObject(view, kExpandTokenKey) unsignedLongLongValue] + 1;
  objc_setAssociatedObject(view, kExpandTokenKey, @(nextToken), OBJC_ASSOCIATION_RETAIN_NONATOMIC);

  BOOL isVis = SPLViewEffectivelyVisible(view.superview);
  BOOL reduceMotion = SPLReduceMotion();
  if (visible) {
    BOOL wasClosing = [objc_getAssociatedObject(view, kSaplingClosingKey) boolValue];
    objc_setAssociatedObject(view, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    if (!view.hidden && view.alphaValue >= 0.99 && !wasClosing) {
      return;
    }
    BOOL wasHidden = view.hidden;
    if (wasHidden) {
      view.hidden = NO;
      view.alphaValue = isVis ? 0.0 : 1.0;
    }
    if (isVis) {
      view.wantsLayer = YES;
      [view.superview layoutSubtreeIfNeeded];
      if (!reduceMotion && view.layer != nil) {
        CATransform3D fromT = (!wasHidden && view.layer.presentationLayer != nil)
                                  ? view.layer.presentationLayer.transform
                                  : SPLCenteredTransform(view.layer.bounds, enterScale, 0.0,
                                                         SPLSuperviewDy(view, enterDyDown));
        [view.layer removeAnimationForKey:@"saplingSurfaceReveal"];
        CASpringAnimation *spring = SPLSpringAnimation(
            @"transform", [NSValue valueWithCATransform3D:fromT],
            [NSValue valueWithCATransform3D:CATransform3DIdentity], enterDur, 0.0);
        [view.layer addAnimation:spring forKey:@"saplingSurfaceReveal"];
        view.layer.transform = CATransform3DIdentity;
      }
      [NSAnimationContext
          runAnimationGroup:^(NSAnimationContext *ctx) {
            ctx.duration = enterDur;
            ctx.timingFunction = SPLEaseEnter();
            view.animator.alphaValue = 1.0;
          }
          completionHandler:^{
            if ([objc_getAssociatedObject(view, kExpandTokenKey) unsignedLongLongValue] ==
                nextToken) {
              view.alphaValue = 1.0;
            }
          }];
    } else {
      view.alphaValue = 1.0;
      if (view.layer != nil) {
        [view.layer removeAnimationForKey:@"saplingSurfaceReveal"];
        view.layer.transform = CATransform3DIdentity;
      }
    }
    return;
  }

  if (view.hidden) {
    objc_setAssociatedObject(view, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    return;
  }
  if (isVis) {
    objc_setAssociatedObject(view, kSaplingClosingKey, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.wantsLayer = YES;
    if (!reduceMotion && view.layer != nil) {
      CATransform3D toT =
          SPLCenteredTransform(view.layer.bounds, exitScale, 0.0, SPLSuperviewDy(view, exitDyDown));
      SPLAnimateLayerTransform(view.layer, toT, exitDur, 0.0, YES, @"saplingSurfaceReveal");
    }
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = exitDur;
          ctx.timingFunction = SPLEaseExit();
          view.animator.alphaValue = 0.0;
        }
        completionHandler:^{
          if ([objc_getAssociatedObject(view, kExpandTokenKey) unsignedLongLongValue] ==
              nextToken) {
            view.hidden = YES;
            view.alphaValue = 1.0;
            if (view.layer != nil) {
              [view.layer removeAnimationForKey:@"saplingSurfaceReveal"];
              view.layer.transform = CATransform3DIdentity;
            }
            objc_setAssociatedObject(view, kSaplingClosingKey, nil,
                                     OBJC_ASSOCIATION_RETAIN_NONATOMIC);
          }
        }];
  } else {
    view.hidden = YES;
    view.alphaValue = 1.0;
    if (view.layer != nil) {
      [view.layer removeAnimationForKey:@"saplingSurfaceReveal"];
      view.layer.transform = CATransform3DIdentity;
    }
    objc_setAssociatedObject(view, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
}

void SPLViewSetRevealed(int64_t handle, bool visible, int32_t style) {
  NSView *view = SPLResolveView(handle);
  if (style == 1) {
    SetSurfaceVisible(view, visible ? YES : NO, kSaplingMotionModerate, kSaplingMotionModerateExit,
                      0.96, 8.0, 0.96, 6.0);
  } else {
    SetSurfaceVisible(view, visible ? YES : NO, kSaplingMotionSlow, kSaplingMotionSlowExit, 0.985,
                      -6.0, 0.985, -6.0);
  }
}

static void ApplyAxisSizeConstraint(NSView *view, NSLayoutDimension *anchor, const void *key,
                                    double value) {
  NSLayoutConstraint *existing = objc_getAssociatedObject(view, key);
  if (value >= 0.0) {
    if (existing != nil) {
      existing.constant = value;
      existing.active = YES;
    } else {
      NSLayoutConstraint *created = [anchor constraintEqualToConstant:value];
      created.active = YES;
      objc_setAssociatedObject(view, key, created, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
  } else if (existing != nil) {
    existing.active = NO;
    objc_setAssociatedObject(view, key, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
}

void SPLViewSetSize(int64_t handle, double width, double height) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  ApplyAxisSizeConstraint(view, view.widthAnchor, kWidthConstraintKey, width);
  ApplyAxisSizeConstraint(view, view.heightAnchor, kHeightConstraintKey, height);
}

void SPLViewSetTooltip(int64_t handle, const char *tooltip) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  NSString *tip = SPLStringFromUTF8(tooltip);
  view.toolTip = tip.length > 0 ? tip : nil;
}

void SPLViewSetHighlight(int64_t handle, bool highlighted, double cornerRadius) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  view.wantsLayer = YES;
  view.layer.cornerRadius = cornerRadius;
  view.layer.masksToBounds = NO;
  view.layer.backgroundColor =
      highlighted ? [NSColor.controlAccentColor colorWithAlphaComponent:0.18].CGColor : nil;
}

void SPLViewSetRowState(int64_t handle, int32_t state, double cornerRadius) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  view.wantsLayer = YES;
  view.layer.cornerCurve = kCACornerCurveContinuous;
  view.layer.cornerRadius = cornerRadius;
  view.layer.masksToBounds = NO;
  BOOL parentFluid = SPLHasFluidHoverFlag(view.superview);
  CGColorRef targetColor = NULL;
  if (state == 2) {
    targetColor = [NSColor.controlAccentColor colorWithAlphaComponent:0.20].CGColor;
  } else if (state == 1 && !parentFluid) {
    BOOL dark = SPLAppearanceIsDark(view.effectiveAppearance);
    targetColor = dark ? [NSColor colorWithWhite:1.0 alpha:0.06].CGColor
                       : [NSColor colorWithWhite:0.0 alpha:0.04].CGColor;
  }
  NSTimeInterval dur = 0.0;
  if (SPLViewEffectivelyVisible(view)) {
    dur =
        (state == 2 || (state == 1 && !parentFluid)) ? kSaplingMotionFast : kSaplingMotionFastExit;
  }
  SPLAnimateLayerColor(view.layer, @"backgroundColor", targetColor, dur, @"rowStateBg");
}

void SPLViewPopMenu(int64_t viewHandle, const char *itemsNl, int32_t checkedIndex,
                    uint64_t handler) {
  NSView *anchor = SPLResolveView(viewHandle);
  NSString *raw = SPLStringFromUTF8(itemsNl);
  if (anchor == nil || raw.length == 0) {
    return;
  }
  NSArray<NSString *> *parts = [raw componentsSeparatedByString:@"\n"];
  NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
  menu.autoenablesItems = NO;
  NSMutableArray<SaplingTarget *> *targets = [[NSMutableArray alloc] init];
  for (NSInteger i = 0; i < (NSInteger)parts.count; i++) {
    NSString *label = parts[(NSUInteger)i];
    if ([label isEqualToString:@"-"]) {
      [menu addItem:[NSMenuItem separatorItem]];
      continue;
    }
    SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
    target.payload = [NSString stringWithFormat:@"%ld", (long)i];
    [targets addObject:target];
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:label
                                                  action:@selector(fire:)
                                           keyEquivalent:@""];
    item.target = target;
    if (i == checkedIndex) {
      item.state = NSControlStateValueOn;
    }
    [menu addItem:item];
  }
  objc_setAssociatedObject(menu, kMenuTargetsKey, targets, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  SPLPanelSetDismissSuppressed(true);
  [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0.0, 0.0) inView:anchor];
  SPLPanelSetDismissSuppressed(false);
}

static void AttachClickRecognizer(NSView *view, const void *targetKey, const void *recKey,
                                  NSInteger clicks, uint64_t handler) {
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  NSClickGestureRecognizer *existing = objc_getAssociatedObject(view, recKey);
  if (existing != nil) {
    existing.target = target;
  } else {
    NSClickGestureRecognizer *click =
        [[NSClickGestureRecognizer alloc] initWithTarget:target action:@selector(fire:)];
    click.numberOfClicksRequired = clicks;
    [view addGestureRecognizer:click];
    objc_setAssociatedObject(view, recKey, click, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
  objc_setAssociatedObject(view, targetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

void SPLViewOnPress(int64_t handle, uint64_t handler) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  if (!SPLInternalConfigureStackHandlers(view, 0, handler)) {
    AttachClickRecognizer(view, kPressTargetKey, kPressRecognizerKey, 1, handler);
  }
}

void SPLViewOnDoubleClick(int64_t handle, uint64_t handler) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  if (!SPLInternalConfigureStackHandlers(view, 1, handler)) {
    AttachClickRecognizer(view, kDoubleClickTargetKey, kDoubleClickRecognizerKey, 2, handler);
  }
}

void SPLViewOnHover(int64_t handle, uint64_t handler) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  SPLInternalConfigureStackHandlers(view, 2, handler);
}

void SPLViewFocus(int64_t handle) {
  NSView *view = SPLResolveView(handle);
  if (view != nil && view.window != nil) {
    [view.window makeFirstResponder:view];
  }
}
