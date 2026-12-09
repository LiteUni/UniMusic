#import "list_helpers.h"
#import "motion.h"
#import "sapling_internal.h"

@interface SaplingFadeView : NSView
@property(nonatomic, strong) NSView *contentView;
@property(nonatomic, assign) BOOL logicalVisible;
@property(nonatomic, assign) BOOL hasInitialized;
@end

@implementation SaplingFadeView
- (NSView *)hitTest:(NSPoint)point {
  if (!self.logicalVisible) {
    return nil;
  }
  return [super hitTest:point];
}
@end

void SPLViewResetInteractiveDescendants(NSView *root) {
  if (root == nil) {
    return;
  }
  SPLResetStackHover(root);
  for (NSView *sub in root.subviews) {
    if ([sub isKindOfClass:[SaplingInteractiveControlView class]]) {
      [(SaplingInteractiveControlView *)sub resetInteractionState];
    } else {
      SPLViewResetInteractiveDescendants(sub);
    }
  }
}

int64_t SPLFadeCreate(int64_t contentHandle) {
  NSView *content = SPLResolveView(contentHandle);
  if (content == nil) {
    return 0;
  }
  SaplingFadeView *box = [[SaplingFadeView alloc] init];
  box.translatesAutoresizingMaskIntoConstraints = NO;
  box.wantsLayer = YES;
  box.layer.opacity = 0.0F;
  content.translatesAutoresizingMaskIntoConstraints = NO;
  [box addSubview:content];
  [NSLayoutConstraint activateConstraints:@[
    [content.topAnchor constraintEqualToAnchor:box.topAnchor],
    [content.leadingAnchor constraintEqualToAnchor:box.leadingAnchor],
    [content.trailingAnchor constraintEqualToAnchor:box.trailingAnchor],
    [content.bottomAnchor constraintEqualToAnchor:box.bottomAnchor],
  ]];
  box.contentView = content;
  return SPLPutHandle(box);
}

void SPLFadeSetVisible(int64_t handle, bool visible) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingFadeView class]]) {
    return;
  }
  SaplingFadeView *box = (SaplingFadeView *)obj;
  box.wantsLayer = YES;
  BOOL vis = visible ? YES : NO;
  if (!box.hasInitialized || !SPLViewEffectivelyVisible(box.superview)) {
    box.hasInitialized = YES;
    box.logicalVisible = vis;
    [box.layer removeAnimationForKey:@"saplingFadeOp"];
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    box.layer.opacity = vis ? 1.0F : 0.0F;
    [CATransaction commit];
    if (!vis) {
      SPLViewResetInteractiveDescendants(box.contentView);
    }
    return;
  }
  if (box.logicalVisible == vis) {
    return;
  }
  box.logicalVisible = vis;
  if (!vis) {
    SPLViewResetInteractiveDescendants(box.contentView);
  }
  SPLAnimateLayerOpacity(box.layer, vis ? 1.0F : 0.0F,
                         vis ? kSaplingMotionFast : kSaplingMotionFastExit, !vis, @"saplingFadeOp");
}

@interface SaplingTransitionView : NSView
@property(nonatomic, strong) NSView *contentView;
@property(nonatomic, strong) id pendingSnapshot;
@property(nonatomic, assign) NSRect pendingRect;
@property(nonatomic, assign) int32_t pendingDir;
@property(nonatomic, assign) BOOL hasPending;
@property(nonatomic, assign) uint64_t transitionToken;
@property(nonatomic, weak) CALayer *ghostLayer;
@end

@implementation SaplingTransitionView
- (BOOL)isFlipped {
  return YES;
}
@end

int64_t SPLTransitionBoxCreate(int64_t contentHandle) {
  NSView *content = SPLResolveView(contentHandle);
  if (content == nil) {
    return 0;
  }
  SaplingTransitionView *box = [[SaplingTransitionView alloc] init];
  box.translatesAutoresizingMaskIntoConstraints = NO;
  box.wantsLayer = YES;
  content.translatesAutoresizingMaskIntoConstraints = NO;
  content.wantsLayer = YES;
  [box addSubview:content];
  [NSLayoutConstraint activateConstraints:@[
    [content.topAnchor constraintEqualToAnchor:box.topAnchor],
    [content.leadingAnchor constraintEqualToAnchor:box.leadingAnchor],
    [content.trailingAnchor constraintEqualToAnchor:box.trailingAnchor],
    [content.bottomAnchor constraintEqualToAnchor:box.bottomAnchor],
  ]];
  box.contentView = content;
  return SPLPutHandle(box);
}

void SPLTransitionBoxPrepare(int64_t handle, int32_t direction) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingTransitionView class]]) {
    return;
  }
  SaplingTransitionView *box = (SaplingTransitionView *)obj;
  if (!SPLViewEffectivelyVisible(box) || NSWidth(box.contentView.bounds) < 2.0 ||
      NSHeight(box.contentView.bounds) < 2.0) {
    box.hasPending = NO;
    box.pendingSnapshot = nil;
    return;
  }
  box.pendingRect = box.contentView.bounds;
  box.pendingSnapshot = SPLSnapshotLayerContents(box.contentView);
  box.pendingDir = direction;
  box.hasPending = (box.pendingSnapshot != nil);
}

void SPLTransitionBoxCommit(int64_t handle) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingTransitionView class]]) {
    return;
  }
  SaplingTransitionView *box = (SaplingTransitionView *)obj;
  if (!box.hasPending || box.pendingSnapshot == nil) {
    box.hasPending = NO;
    box.pendingSnapshot = nil;
    return;
  }
  id snap = box.pendingSnapshot;
  NSRect rect = box.pendingRect;
  int32_t dir = box.pendingDir;
  box.hasPending = NO;
  box.pendingSnapshot = nil;

  uint64_t token = ++box.transitionToken;
  if (box.ghostLayer != nil) {
    [box.ghostLayer removeFromSuperlayer];
    box.ghostLayer = nil;
  }
  [box layoutSubtreeIfNeeded];

  BOOL reduceMotion = SPLReduceMotion();
  CALayer *ghost = [CALayer layer];
  ghost.contents = snap;
  CGFloat backing = box.window.backingScaleFactor;
  ghost.contentsScale = backing > 0.0 ? backing : 2.0;
  ghost.contentsGravity = kCAGravityResize;
  ghost.geometryFlipped = [box.layer contentsAreFlipped];
  ghost.frame = rect;
  ghost.zPosition = 40.0;
  [box.layer addSublayer:ghost];
  box.ghostLayer = ghost;
  box.layer.masksToBounds = YES;

  [CATransaction begin];
  [CATransaction setCompletionBlock:^{
    if (box.transitionToken == token) {
      [ghost removeFromSuperlayer];
      box.ghostLayer = nil;
      box.layer.masksToBounds = NO;
    }
  }];
  CABasicAnimation *outFade = [CABasicAnimation animationWithKeyPath:@"opacity"];
  outFade.fromValue = @1.0;
  outFade.toValue = @0.0;
  outFade.duration = kSaplingMotionModerateExit;
  outFade.timingFunction = SPLEaseExit();
  outFade.fillMode = kCAFillModeForwards;
  outFade.removedOnCompletion = NO;
  [ghost addAnimation:outFade forKey:@"saplingTransOutFade"];
  if (dir != 0 && !reduceMotion) {
    CABasicAnimation *outSlide = [CABasicAnimation animationWithKeyPath:@"transform"];
    outSlide.fromValue = [NSValue valueWithCATransform3D:CATransform3DIdentity];
    outSlide.toValue = [NSValue
        valueWithCATransform3D:CATransform3DMakeTranslation(-(CGFloat)dir * 12.0, 0.0, 0.0)];
    outSlide.duration = kSaplingMotionModerateExit;
    outSlide.timingFunction = SPLEaseExit();
    outSlide.fillMode = kCAFillModeForwards;
    outSlide.removedOnCompletion = NO;
    [ghost addAnimation:outSlide forKey:@"saplingTransOutSlide"];
  }
  [CATransaction commit];

  box.contentView.wantsLayer = YES;
  CALayer *inLayer = box.contentView.layer;
  if (inLayer != nil) {
    [inLayer removeAnimationForKey:@"saplingTransInFade"];
    [inLayer removeAnimationForKey:@"saplingTransInSlide"];
    CABasicAnimation *inFade = [CABasicAnimation animationWithKeyPath:@"opacity"];
    inFade.fromValue = @0.0;
    inFade.toValue = @1.0;
    inFade.duration = kSaplingMotionModerate;
    inFade.timingFunction = SPLEaseEnter();
    [inLayer addAnimation:inFade forKey:@"saplingTransInFade"];
    if (dir != 0 && !reduceMotion) {
      CATransform3D fromT = CATransform3DMakeTranslation((CGFloat)dir * 12.0, 0.0, 0.0);
      CASpringAnimation *inSlide = SPLSpringAnimation(
          @"transform", [NSValue valueWithCATransform3D:fromT],
          [NSValue valueWithCATransform3D:CATransform3DIdentity], kSaplingMotionModerate, 0.0);
      [inLayer addAnimation:inSlide forKey:@"saplingTransInSlide"];
    }
  }
}
