# Release chores, run in order.
class Release
  def initialize(deploy_target, dependencies)
    @deploy_target = deploy_target
    @dependencies = dependencies
    @deploy_log = []
  end

  def depends_on?(name)
    @dependencies.include?(name)
  end

  def run
    @dependencies.each { |dependency| prepare(dependency) }
    @deploy_log << "shipped to #{@deploy_target}"

  end
end
